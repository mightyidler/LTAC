//! Uses the existing tray app's interactive session, never service Session 0.
use super::*;
use ltac::screen_protection::{InputSample, Policy, Sampler, Signal};
use std::sync::atomic::Ordering;

fn failure_message(error: &anyhow::Error) -> &'static str {
    let detail = format!("{error:#}").to_ascii_lowercase();
    if detail.contains("insufficient permissions") || detail.contains("requires pairing") {
        "화면 보호 권한이 없습니다. TV를 다시 연결해 권한을 승인해주세요."
    } else {
        "화면 보호 요청을 완료하지 못했어요. TV와 연결 상태를 확인해주세요."
    }
}

pub(super) fn native_event(state: &Desktop, event: Event) {
    let Ok(mut session) = state.screen_session.lock() else {
        return;
    };
    if !session.apply(event) {
        return;
    }
    state
        .screen_allowed
        .store(session.allowed(), Ordering::Release);
    drop(session);
    state.screen_epoch.fetch_add(1, Ordering::AcqRel);
    state.screen_changed.notify_one();
}

struct Environment {
    notification_state: Option<i32>,
    execution_state: Option<u32>,
}

impl Environment {
    fn allow_auto(&self) -> bool {
        use windows_sys::Win32::{
            System::Power::ES_DISPLAY_REQUIRED,
            UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, QUNS_QUIET_TIME},
        };
        self.notification_state
            .is_some_and(|value| matches!(value, QUNS_ACCEPTS_NOTIFICATIONS | QUNS_QUIET_TIME))
            && self
                .execution_state
                .is_some_and(|value| value & ES_DISPLAY_REQUIRED == 0)
    }
}

#[derive(Default)]
struct IdleClock {
    since: Option<u64>,
}

impl IdleClock {
    // Start a new idle interval after startup, resume, media or a settings change.
    fn read(&mut self, allowed: bool, now: u64, system_ms: Option<u32>) -> Option<(u32, u32)> {
        if !allowed || system_ms.is_none() {
            self.since = None;
            return None;
        }
        let elapsed = now.saturating_sub(*self.since.get_or_insert(now));
        let idle = system_ms?.min(elapsed.min(u64::from(u32::MAX)) as u32);
        // Last-input timestamps can go backwards. Preserve the newest activity
        // already observed so a stale timestamp cannot trigger an early timeout.
        self.since = Some(now - u64::from(idle));
        Some(((now as u32).wrapping_sub(idle), idle))
    }
}

fn environment() -> Environment {
    use windows_sys::Win32::{
        System::Power::{CallNtPowerInformation, SystemExecutionState},
        UI::Shell::SHQueryUserNotificationState,
    };
    unsafe {
        let mut notification = 0;
        let mut execution = 0u32;
        let notification_state =
            (SHQueryUserNotificationState(&mut notification) >= 0).then_some(notification);
        let execution_state = (CallNtPowerInformation(
            SystemExecutionState,
            std::ptr::null(),
            0,
            (&mut execution as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        ) == 0)
            .then_some(execution);
        Environment {
            notification_state,
            execution_state,
        }
    }
}

fn system_idle_ms() -> Option<u32> {
    use windows_sys::Win32::{
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    };
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SendInput also updates this clock. It can veto automatic entry but
    // must never wake the panel or act as a physical shortcut.
    unsafe { (GetLastInputInfo(&mut info) != 0).then(|| GetTickCount().wrapping_sub(info.dwTime)) }
}

fn sample(policy: Policy, allow_auto: bool, device: Option<(u32, u32)>) -> Option<InputSample> {
    if !policy.enabled || !policy.allowed {
        return None;
    }
    if let Some((token, idle_ms)) = device {
        return Some(InputSample {
            token,
            idle_ms,
            allow_auto,
        });
    }
    // The timer is paused during media/fullscreen use. Represent inhibition
    // without pretending missing device data is a session boundary (Disabled).
    (!allow_auto).then_some(InputSample {
        token: 0,
        idle_ms: policy.timeout_seconds.saturating_mul(1000),
        allow_auto: false,
    })
}

async fn send(state: &Desktop, signal: Signal) -> Result<()> {
    if signal != Signal::Disabled
        && (!state.screen_allowed.load(Ordering::Acquire) || ltac::lifecycle::is_ending())
    {
        return Ok(());
    }
    if state.service_mode {
        let sequence = state.screen_sequence.fetch_add(1, Ordering::AcqRel);
        ltac::service_ipc::request(ltac::service_ipc::Request::ScreenProtection {
            signal,
            sequence,
            source: state.screen_source,
        })
        .await?;
    } else if let Ok(route) = state.events.read()
        && let Some(sender) = &route.watcher
    {
        let _ = sender.send(Notice {
            preceding: None,
            event: Event::ScreenProtection(signal),
            suspend_ack: None,
        });
    }
    Ok(())
}

// Copy only the four policy fields on the idle timer. Never clone the TV lists here.
fn current_policy(state: &Desktop) -> Option<Policy> {
    let s = state.view.read().ok()?;
    Some(Policy {
        enabled: s.screen_enabled && s.configured,
        allowed: state.screen_allowed.load(Ordering::Acquire) && !ltac::lifecycle::is_ending(),
        shortcut_enabled: s.screen_shortcut_enabled,
        timeout_seconds: s.screen_timeout_seconds,
    })
}

fn prepare_input(
    signal: Signal,
    tracking: &mut bool,
    register: impl FnOnce(bool) -> std::result::Result<(), String>,
    report: impl FnOnce(String),
) -> bool {
    let need_wake = matches!(signal, Signal::Idle | Signal::Toggle);
    if *tracking != need_wake && signal != Signal::Inhibited {
        if let Err(error) = register(need_wake) {
            report(error);
            // A failed registration must block blanking, but a failed
            // unregistration must never block restoration.
            return !need_wake;
        }
        *tracking = need_wake;
    }
    true
}

pub(super) fn start(app: Backend, mut toggles: tokio::sync::mpsc::Receiver<()>) {
    tokio::spawn(async move {
        let state = app.state();
        let mut sampler = Sampler::default();
        let mut observed_epoch = u64::MAX;
        let mut idle_clock = IdleClock::default();
        let mut tracking = false;
        loop {
            let Some(before) = current_policy(&state) else {
                return;
            };
            let enabled = before.enabled && before.allowed;
            let toggled = tokio::select! {
                biased;
                value = toggles.recv() => { if value.is_none() { return; } true },
                _ = state.screen_changed.notified() => false,
                _ = async { if enabled { tokio::time::sleep(Duration::from_millis(500)).await; } else { std::future::pending::<()>().await; } } => false,
            };
            let Some(policy) = current_policy(&state) else {
                return;
            };
            let epoch = state.screen_epoch.load(Ordering::Acquire);
            if observed_epoch != epoch {
                sampler.reset();
                observed_epoch = epoch;
                idle_clock.since = None;
            }
            let environment = environment();
            let allow_auto = environment.allow_auto();
            let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
            let system_ms = system_idle_ms();
            let enabled = policy.enabled && policy.allowed;
            let idle = idle_clock.read(enabled && allow_auto, now, system_ms);
            // While the panel may be off only a real device event can restore it.
            // Never turn missing input data into a Disabled ownership boundary.
            let timeout = policy.timeout_seconds.saturating_mul(1000);
            let device = if tracking {
                // A toggle can also turn the panel back on. Allow another idle
                // episode only after a full system-idle interval, never merely
                // because the last Raw Input packet has aged.
                state
                    .screen_hotkey
                    .input_idle()
                    .filter(|(_, age)| *age < timeout)
                    .or_else(|| idle.filter(|(_, age)| *age >= timeout))
            } else {
                idle
            };
            if enabled && !toggled && device.is_none() && (tracking || allow_auto) {
                continue;
            }
            let input = sample(policy, allow_auto, device);
            let Some(signal) = sampler.update(policy, input, toggled, now) else {
                continue;
            };
            if !prepare_input(
                signal,
                &mut tracking,
                |enabled| state.screen_hotkey.set_input_enabled(enabled),
                |error| {
                    let _ = state
                        .journal
                        .clone()
                        .record("panel_input_failed", json!({"error":error}));
                    update(&state.view, &app, |s| {
                        s.error = Some(
                            "화면 보호 입력 감지를 시작하지 못했어요. LTAC를 다시 실행해주세요."
                                .into(),
                        );
                    });
                },
            ) {
                idle_clock.since = None;
                sampler.reset();
                continue;
            }
            if matches!(signal, Signal::Idle | Signal::Toggle) {
                idle_clock.since = None;
            }
            // Edges only: enough evidence to explain a missed timeout without
            // polling the TV or retaining input content/window titles.
            let _ = state.journal.clone().record(
                "panel_activity",
                json!({
                    "signal": signal,
                    "timeout_seconds": policy.timeout_seconds,
                    "allowed": policy.allowed,
                    "device_idle_ms": device.map(|(_,idle_ms)| idle_ms),
                    "system_idle_ms": system_ms,
                    "allow_auto": allow_auto,
                    "input_tracking": tracking,
                    "notification_state": environment.notification_state,
                    "execution_state": environment.execution_state,
                }),
            );
            let result = {
                let operation = send(&state, signal);
                tokio::pin!(operation);
                tokio::select! {
                    biased;
                    _ = state.screen_changed.notified() => { sampler.reset(); continue; },
                    result = &mut operation => result,
                }
            };
            if let Err(error) = result {
                let _ = state
                    .journal
                    .clone()
                    .record("panel_ipc_failed", json!({"error":error.to_string()}));
                // Panel failures must reach the same error surface as user
                // commands; logging alone made a rejected feature look inert.
                update(&state.view, &app, |s| {
                    s.error = Some(failure_message(&error).into());
                });
            }
        }
    });
}

pub(super) async fn set_screen_protection(
    state: Arc<Desktop>,
    app: Backend,
    enabled: bool,
    timeout_seconds: u32,
    shortcut_enabled: bool,
    shortcut: Option<String>,
) -> std::result::Result<(), String> {
    let _operation = state
        .operation
        .try_lock()
        .map_err(|_| "다른 작업을 처리 중입니다.")?;
    if !ltac::screen_protection::valid_seconds(timeout_seconds) {
        return Err("화면 보호 시간은 10초에서 30분 사이로 지정해주세요.".into());
    }
    if let Some(value) = &shortcut {
        ui::parse_shortcut(value)?;
    }
    let previous = read(&state)?;
    if let (Some(a), Some(b)) = (&shortcut, &previous.shortcut)
        && ui::parse_shortcut(a)? == ui::parse_shortcut(b)?
    {
        return Err("이미 다른 LTAC 단축키에 지정된 조합입니다.".into());
    }
    let mut prefs = Preferences::from(&previous);
    prefs.screen_enabled = enabled;
    prefs.screen_timeout_seconds = timeout_seconds;
    prefs.screen_shortcut_enabled = shortcut_enabled;
    prefs.screen_shortcut = shortcut.clone();
    state.screen_hotkey.set(if enabled && shortcut_enabled {
        shortcut.clone()
    } else {
        None
    })?;
    if write_preferences(&state.path, &prefs).is_err() {
        let _ = state.screen_hotkey.set(
            if previous.screen_enabled && previous.screen_shortcut_enabled {
                previous.screen_shortcut.clone()
            } else {
                None
            },
        );
        return Err("설정을 저장하지 못했어요.".into());
    }
    update(&state.view, &app, |s| {
        s.screen_enabled = enabled;
        s.screen_timeout_seconds = timeout_seconds;
        s.screen_shortcut_enabled = shortcut_enabled;
        s.screen_shortcut = shortcut;
        s.error = None;
    });
    if !enabled {
        let _ = send(&state, Signal::Disabled).await;
    }
    if !state.service_mode && !previous.automatic && previous.screen_enabled != enabled {
        stop_watcher(&state).await;
        if (enabled || previous.automatic)
            && previous.configured
            && let Err(error) = start_watcher(&state, &app, None).await
        {
            let _ = write_preferences(&state.path, &Preferences::from(&previous));
            let _ = state.screen_hotkey.set(
                if previous.screen_enabled && previous.screen_shortcut_enabled {
                    previous.screen_shortcut.clone()
                } else {
                    None
                },
            );
            update(&state.view, &app, |s| {
                s.screen_enabled = previous.screen_enabled;
                s.screen_timeout_seconds = previous.screen_timeout_seconds;
                s.screen_shortcut_enabled = previous.screen_shortcut_enabled;
                s.screen_shortcut = previous.screen_shortcut.clone();
            });
            return Err(error.to_string());
        }
    }
    state.screen_epoch.fetch_add(1, Ordering::AcqRel);
    state.screen_changed.notify_one();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_and_automatic_blanking_both_require_input_tracking() {
        let mut tracking = false;
        for signal in [Signal::Toggle, Signal::Idle] {
            assert!(!prepare_input(
                signal,
                &mut tracking,
                |_| Err("failed".into()),
                |_| {}
            ));
            assert!(!tracking);
        }
        assert!(prepare_input(
            Signal::Toggle,
            &mut tracking,
            |_| Ok(()),
            |_| panic!()
        ));
        assert!(tracking);
        assert!(prepare_input(
            Signal::Inhibited,
            &mut tracking,
            |_| panic!(),
            |_| panic!()
        ));
        assert!(prepare_input(
            Signal::Active,
            &mut tracking,
            |_| Err("failed".into()),
            |_| {}
        ));
        assert!(tracking);
        assert!(prepare_input(
            Signal::Disabled,
            &mut tracking,
            |_| Ok(()),
            |_| panic!()
        ));
        assert!(!tracking);
    }

    #[test]
    fn system_activity_and_inhibition_restart_the_idle_delay() {
        let mut clock = IdleClock::default();
        assert_eq!(clock.read(true, 0, Some(90_000)), Some((0, 0)));
        assert_eq!(clock.read(true, 30_437, Some(31)), Some((30_406, 31)));
        assert_eq!(clock.read(true, 30_937, Some(90_000)), Some((30_406, 531)));
        assert_eq!(clock.read(false, 60_437, Some(30_031)), None);
        assert_eq!(clock.read(true, 90_000, Some(60_000)), Some((90_000, 0)));
        assert_eq!(
            clock.read(true, 120_000, Some(90_000)),
            Some((90_000, 30_000))
        );
        assert_eq!(clock.read(true, 121_000, None), None);
        assert_eq!(clock.read(true, 122_000, Some(92_000)), Some((122_000, 0)));
    }

    #[test]
    fn fullscreen_allows_manual_toggle_and_physical_wake_without_auto_entry() {
        let policy = Policy {
            enabled: true,
            allowed: true,
            shortcut_enabled: true,
            timeout_seconds: 30,
        };
        let mut sampler = Sampler::default();
        let paused = sample(policy, false, None);
        assert_eq!(
            sampler.update(policy, paused, false, 0),
            Some(Signal::Inhibited)
        );
        assert_eq!(
            sampler.update(policy, paused, true, 500),
            Some(Signal::Toggle)
        );
        let mouse = sample(policy, false, Some((1100, 400)));
        assert_eq!(
            sampler.update(policy, mouse, false, 1500),
            Some(Signal::Active)
        );
        assert_eq!(
            sampler.update(policy, paused, false, 32_000),
            Some(Signal::Inhibited)
        );
    }

    #[test]
    fn paused_tracking_does_not_discard_panel_ownership_and_resumes_with_fresh_delay() {
        let policy = Policy {
            enabled: true,
            allowed: true,
            shortcut_enabled: false,
            timeout_seconds: 60,
        };
        let mut sampler = Sampler::default();
        assert_eq!(
            sampler.update(policy, sample(policy, false, None), false, 0),
            Some(Signal::Inhibited)
        );
        assert_eq!(
            sampler.update(policy, sample(policy, false, None), false, 500),
            None
        );
        assert_eq!(
            sampler.update(policy, sample(policy, true, Some((1, 500))), false, 1000),
            Some(Signal::Active)
        );
        assert_eq!(
            sampler.update(
                policy,
                sample(policy, true, Some((1, 59_999))),
                false,
                60_499
            ),
            None
        );
        assert_eq!(
            sampler.update(
                policy,
                sample(policy, true, Some((1, 60_000))),
                false,
                60_500
            ),
            Some(Signal::Idle)
        );
        assert!(
            sample(
                Policy {
                    allowed: false,
                    ..policy
                },
                false,
                None
            )
            .is_none()
        );
    }
    #[test]
    fn panel_permission_and_transport_failures_have_actionable_ui_messages() {
        let denied = anyhow::anyhow!("TV rejected request: 401 insufficient permissions");
        assert!(failure_message(&denied).contains("권한"));
        assert!(failure_message(&denied).contains("다시 연결"));
        let pairing = anyhow::Error::new(ltac::ssap::Error::PairingRequired);
        assert_eq!(failure_message(&pairing), failure_message(&denied));
        assert!(
            failure_message(&anyhow::anyhow!("Service request timed out")).contains("연결 상태")
        );
    }
    #[test]
    fn old_preferences_default_off_and_new_settings_survive_other_changes() {
        let old: Preferences =
            serde_json::from_str(r#"{"automatic":true,"shortcut":"F8"}"#).unwrap();
        assert!(!old.screen_enabled && !old.screen_shortcut_enabled);
        assert_eq!(old.screen_timeout_seconds, 90);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.json");
        write_preferences(
            &path,
            &Preferences {
                screen_enabled: true,
                screen_timeout_seconds: 91,
                screen_shortcut_enabled: true,
                screen_shortcut: Some("Ctrl+F9".into()),
                ..Default::default()
            },
        )
        .unwrap();
        save_preferences(&path, false).unwrap();
        let (view, _) = initial_view(&path, false, false).unwrap();
        assert!(view.screen_enabled && view.screen_shortcut_enabled);
        assert_eq!(view.screen_timeout_seconds, 91);
        assert_eq!(view.screen_shortcut.as_deref(), Some("Ctrl+F9"));
        assert!(!view.automatic);
    }

    #[test]
    fn ten_second_delay_survives_preference_reload() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.json");
        write_preferences(
            &path,
            &Preferences {
                screen_enabled: true,
                screen_timeout_seconds: 10,
                ..Default::default()
            },
        )
        .unwrap();
        let (view, _) = initial_view(&path, false, false).unwrap();
        assert!(view.screen_enabled);
        assert_eq!(view.screen_timeout_seconds, 10);
    }
}
