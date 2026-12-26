//! Raw Input on the tray hotkey thread. No hooks, capture or legacy-input suppression.
use std::{
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::SystemInformation::GetTickCount64,
    UI::{
        Input::{KeyboardAndMouse::GetAsyncKeyState, *},
        WindowsAndMessaging::*,
    },
};
#[derive(Clone, Copy, Default)]
struct Scroll {
    down: bool,
    last: Option<u32>,
}

impl Scroll {
    fn press(&mut self, down: bool, modified: bool, now: u32) -> bool {
        let held = std::mem::replace(&mut self.down, down);
        if !down || held || modified {
            return false;
        }
        // Some devices emit whole down/up bursts. Require a quiet interval
        // after the last down, including rejected duplicates.
        self.last
            .replace(now)
            .is_none_or(|last| now.wrapping_sub(last) >= 250)
    }
}

#[derive(Default)]
pub struct Activity(AtomicU64);

impl Activity {
    pub fn sample(&self) -> Option<(u32, u32)> {
        let tick = self.0.load(Ordering::Acquire);
        (tick != 0).then(|| {
            let elapsed = unsafe { GetTickCount64() }.saturating_sub(tick);
            (tick as u32, elapsed.min(u64::from(u32::MAX)) as u32)
        })
    }
}

#[derive(Default)]
pub struct Registration {
    window: HWND,
    scroll: Scroll,
    shortcut: bool,
    wake: bool,
}

impl Registration {
    pub fn shortcut(&mut self, enabled: bool) -> std::io::Result<()> {
        if self.shortcut != enabled {
            if !self.wake {
                self.device(6, enabled)?;
            }
            self.scroll = Scroll::default();
            self.shortcut = enabled;
        }
        Ok(())
    }

    pub fn wake(&mut self, enabled: bool, activity: &Activity) -> std::io::Result<()> {
        if enabled != self.wake {
            if !self.shortcut {
                self.device(6, enabled)?;
            }
            if let Err(error) = self.device(2, enabled) {
                if !self.shortcut {
                    let _ = self.device(6, !enabled);
                }
                return Err(error);
            }
            self.wake = enabled;
            activity.0.store(0, Ordering::Release);
        }
        Ok(())
    }

    fn device(&mut self, usage: u16, enabled: bool) -> std::io::Result<()> {
        if self.window.is_null() {
            self.window = unsafe {
                CreateWindowExW(
                    0,
                    windows_sys::w!("STATIC"),
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if self.window.is_null() {
                return Err(std::io::Error::last_os_error());
            }
        }
        let device = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: usage,
            dwFlags: if enabled {
                RIDEV_INPUTSINK
            } else {
                RIDEV_REMOVE
            },
            hwndTarget: if enabled { self.window } else { null_mut() },
        };
        if unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn receive(&mut self, msg: &MSG, activity: &Activity) -> bool {
        if msg.hwnd != self.window || msg.message != WM_INPUT {
            return false;
        }
        let mut raw = RAWINPUT::default();
        let mut bytes = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                msg.lParam as HRAWINPUT,
                RID_INPUT,
                (&mut raw as *mut RAWINPUT).cast(),
                &mut bytes,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read == u32::MAX || raw.header.hDevice.is_null() {
            return false;
        }
        match raw.header.dwType {
            RIM_TYPEKEYBOARD => {
                let key = unsafe { raw.data.keyboard };
                let down = matches!(key.Message, WM_KEYDOWN | WM_SYSKEYDOWN);
                if self.shortcut && key.VKey == 0x91 {
                    let modified = [0x10, 0x11, 0x12, 0x5b, 0x5c]
                        .into_iter()
                        .any(|key| unsafe { GetAsyncKeyState(key) < 0 });
                    return self.scroll.press(down, modified, msg.time);
                }
                if !down || key.VKey == 255 {
                    return false;
                }
            }
            RIM_TYPEMOUSE => {
                let mouse = unsafe { raw.data.mouse };
                if mouse.lLastX == 0
                    && mouse.lLastY == 0
                    && unsafe { mouse.Anonymous.ulButtons } == 0
                {
                    return false;
                }
            }
            _ => return false,
        }
        if self.wake {
            activity
                .0
                .store(unsafe { GetTickCount64() }, Ordering::Release);
        }
        false
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if self.wake {
            let _ = self.device(2, false);
        }
        if self.shortcut || self.wake {
            let _ = self.device(6, false);
        }
        if !self.window.is_null() {
            unsafe { DestroyWindow(self.window) };
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyboard_shortcut_survives_wake_registration_and_removal() {
        let mut raw = Registration::default();
        let activity = Activity::default();
        raw.shortcut(true).unwrap();
        assert!(!raw.window.is_null());
        assert!(!raw.wake);
        raw.wake(true, &activity).unwrap();
        assert!(activity.sample().is_none());
        activity.0.store(1, Ordering::Release);
        raw.wake(false, &activity).unwrap();
        assert!(activity.sample().is_none());
        assert!(raw.shortcut);
        raw.shortcut(false).unwrap();
        raw.wake(true, &activity).unwrap();
        raw.wake(false, &activity).unwrap();
    }

    #[test]
    fn scroll_requires_a_fresh_unmodified_press() {
        let mut scroll = Scroll::default();
        assert!(scroll.press(true, false, 0));
        for time in [1, 3, 147, 291, 435] {
            assert!(!scroll.press(false, false, time));
            assert!(!scroll.press(true, false, time));
        }
        assert!(!scroll.press(true, false, 900));
        assert!(!scroll.press(false, false, 901));
        assert!(!scroll.press(true, true, 950));
        assert!(!scroll.press(true, false, 960));
        assert!(!scroll.press(false, false, 970));
        assert!(scroll.press(true, false, 1000));
    }
}
