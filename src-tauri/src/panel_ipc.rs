//! The settings child receives snapshots and sends commands over inherited
//! stdin/stdout pipes. The tray owns configuration, TV control and updating.
use super::*;
use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, BufWriter, Read},
    os::windows::process::CommandExt,
    process::{Child, ChildStdin, Stdio},
    sync::{
        Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};
use tokio::sync::{mpsc as async_mpsc, oneshot, watch};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum UpdateStatus {
    Idle,
    Checking,
    Installing,
    Installed,
    Latest,
    Retry,
}

impl UpdateStatus {
    pub(super) fn busy(self) -> bool {
        matches!(self, Self::Checking | Self::Installing)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Idle => "업데이트 확인",
            Self::Checking => "확인 중",
            Self::Installing => "업데이트 진행 중",
            Self::Installed => "업데이트 완료",
            Self::Latest => "최신 버전",
            Self::Retry => "다시 확인",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Command {
    Search,
    Cancel(bool),
    Pair(String, bool),
    Add(String, Option<String>),
    Edit(String, String, Option<String>),
    Delete(String),
    Hdmi(String, u8),
    Automatic(bool),
    Keep(bool),
    Sleep(bool, Option<String>),
    Screen(bool, u32, bool, Option<String>),
    GameBackground(game_background::Edit),
    LanguageChanged,
    Update,
}

impl Command {
    async fn run(self, app: Backend, tray: native::Sender) -> Reply {
        let state = app.try_state().ok_or("LTAC is shutting down")?;
        match self {
            Self::Search => discover_tvs(state, app).await,
            Self::Cancel(home) => cancel_connection(state, app, Some(home)).await,
            Self::Pair(id, reset) => pair_tv(state, app, Some(id), None, Some(reset), None).await,
            Self::Add(ip, mac) => pair_tv(state, app, None, Some(ip), None, mac).await,
            Self::Edit(id, ip, mac) => ui::edit_device(state, app, id, ip, mac).await,
            Self::Delete(id) => ui::remove_device(state, app, id).await,
            Self::Hdmi(id, port) => ui::set_device_hdmi(state, app, id, port).await,
            Self::Automatic(on) => set_automatic(state, app, on).await,
            Self::Keep(on) => ui::set_keep_tv_on(state, app, on).await,
            Self::Sleep(on, key) => ui::set_shortcut(state, app, on, key).await,
            Self::Screen(on, seconds, shortcut, key) => {
                screen::set_screen_protection(state, app, on, seconds, shortcut, key).await
            }
            Self::GameBackground(edit) => game_background::save_settings(state, app, edit).await,
            Self::LanguageChanged => tray
                .send(native::Message::LanguageChanged)
                .map_err(|error| error.to_string()),
            Self::Update => {
                {
                    let mut snapshot = state.view.write().map_err(|error| error.to_string())?;
                    if snapshot.update_status.busy() {
                        return Ok(());
                    }
                    snapshot.update_status = UpdateStatus::Checking;
                    app.changed.notify_one();
                }
                match crate::updater::check(|| {
                    update(&state.view, &app, |s| {
                        s.update_status = UpdateStatus::Installing
                    });
                })
                .await
                {
                    Ok(true) => tray
                        .send(native::Message::Quit)
                        .map_err(|error| error.to_string()),
                    result => {
                        update(&state.view, &app, |s| {
                            s.update_status = if result.is_ok() {
                                UpdateStatus::Latest
                            } else {
                                UpdateStatus::Retry
                            };
                        });
                        Ok(())
                    }
                }
            }
        }
    }
}

pub(super) type Reply = std::result::Result<(), String>;

#[derive(Serialize, Deserialize)]
struct Request {
    id: u64,
    command: Command,
}

#[derive(Serialize, Deserialize)]
enum Event {
    Snapshot(Box<Snapshot>),
    Reply(u64, Reply),
    Activate,
}

fn read_frame<T: DeserializeOwned>(
    input: &mut impl BufRead,
    line: &mut Vec<u8>,
) -> Result<Option<T>> {
    const MAX_FRAME: u64 = 1024 * 1024;
    line.clear();
    if input.take(MAX_FRAME).read_until(b'\n', line)? == 0 {
        return Ok(None);
    }
    anyhow::ensure!(line.last() == Some(&b'\n'), "Incomplete settings IPC frame");
    Ok(Some(serde_json::from_slice(line)?))
}

fn write_frame(output: &mut impl Write, data: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *output, data)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

pub(super) struct SettingsProcess {
    child: Child,
    events: mpsc::Sender<Option<Event>>,
    snapshots: tokio::task::JoinHandle<()>,
    reader: thread::JoinHandle<()>,
    writer: thread::JoinHandle<()>,
}

impl SettingsProcess {
    pub(super) fn open(app: Backend, tray: native::Sender) -> Result<Self> {
        let initial = read(&app.state()).map_err(anyhow::Error::msg)?;
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .arg("--settings-ui")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .spawn()
            .context("Start the LTAC settings process")?;
        let id = child.id();
        let input = child.stdout.take().expect("piped settings commands");
        let output: ChildStdin = child.stdin.take().expect("piped settings events");
        let (events, pending) = mpsc::channel();
        events.send(Some(Event::Snapshot(Box::new(initial))))?;
        let writer = thread::spawn(move || {
            let mut output = BufWriter::new(output);
            while let Ok(Some(event)) = pending.recv() {
                if write_frame(&mut output, &event).is_err() {
                    break;
                }
            }
        });
        let publisher = app.clone();
        let outbound = events.clone();
        let snapshots = app.runtime.spawn(async move {
            loop {
                publisher.changed.notified().await;
                let Some(state) = publisher.try_state() else {
                    break;
                };
                if let Ok(snapshot) = read(&state)
                    && outbound
                        .send(Some(Event::Snapshot(Box::new(snapshot))))
                        .is_err()
                {
                    break;
                }
            }
        });
        let outbound = events.clone();
        let reader = thread::spawn(move || {
            let mut input = BufReader::new(input);
            let mut line = Vec::new();
            while let Ok(Some(Request { id, command })) = read_frame(&mut input, &mut line) {
                let controller = app.clone();
                let reply_sink = outbound.clone();
                let tray = tray.clone();
                app.runtime.spawn(async move {
                    let reply = command.run(controller, tray).await;
                    let _ = reply_sink.send(Some(Event::Reply(id, reply)));
                });
            }
            let _ = outbound.send(None);
            let _ = tray.send(native::Message::SettingsClosed(id));
        });
        Ok(Self {
            child,
            events,
            snapshots,
            reader,
            writer,
        })
    }

    pub(super) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(super) fn activate(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None)) && self.events.send(Some(Event::Activate)).is_ok()
    }

    pub(super) fn close(self) {
        let Self {
            mut child,
            events,
            snapshots,
            reader,
            writer,
        } = self;
        snapshots.abort();
        let _ = events.send(None);
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        let _ = writer.join();
    }
}

type PendingReplies = Arc<StdMutex<HashMap<u64, oneshot::Sender<Reply>>>>;

pub(super) enum Control {
    Activate,
    Disconnected,
}

pub(super) struct Client {
    output: BufWriter<std::io::Stdout>,
    pending: PendingReplies,
    id: AtomicU64,
}

impl Client {
    pub(super) fn connect() -> Result<(
        Self,
        watch::Receiver<Snapshot>,
        async_mpsc::UnboundedReceiver<Control>,
    )> {
        let mut input = BufReader::new(std::io::stdin());
        let mut line = Vec::new();
        let Some(Event::Snapshot(initial)) = read_frame(&mut input, &mut line)? else {
            anyhow::bail!("Missing initial settings snapshot");
        };
        let (updates, snapshots) = watch::channel(*initial);
        let (control, controls) = async_mpsc::unbounded_channel();
        let pending: PendingReplies = Default::default();
        let replies = pending.clone();
        thread::spawn(move || {
            while let Ok(Some(event)) = read_frame(&mut input, &mut line) {
                match event {
                    Event::Snapshot(snapshot) => {
                        let _ = updates.send(*snapshot);
                    }
                    Event::Activate => {
                        let _ = control.send(Control::Activate);
                    }
                    Event::Reply(id, result) => {
                        if let Ok(mut replies) = replies.lock()
                            && let Some(reply) = replies.remove(&id)
                        {
                            let _ = reply.send(result);
                        }
                    }
                }
            }
            if let Ok(mut replies) = replies.lock() {
                replies.clear();
            }
            let _ = control.send(Control::Disconnected);
        });
        Ok((
            Self {
                output: BufWriter::new(std::io::stdout()),
                pending,
                id: AtomicU64::new(1),
            },
            snapshots,
            controls,
        ))
    }

    pub(super) fn send(
        &mut self,
        command: Command,
    ) -> std::result::Result<oneshot::Receiver<Reply>, String> {
        let id = self.id.fetch_add(1, Ordering::Relaxed);
        let (send, receive) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|e| e.to_string())?
            .insert(id, send);
        if let Err(error) = write_frame(&mut self.output, &Request { id, command }) {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err(error.to_string());
        }
        Ok(receive)
    }
}
