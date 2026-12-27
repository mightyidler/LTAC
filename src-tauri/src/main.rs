#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop;
mod updater;

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--stage-update") {
        let result = match (
            args.next(),
            args.next().and_then(|arg| arg.into_string().ok()),
        ) {
            (Some(path), Some(run)) => updater::stage_for_installer(path.as_ref(), &run),
            _ => Err(anyhow::anyhow!("Missing update staging arguments")),
        };
        std::process::exit(match result {
            Ok(true) => 0,
            Ok(false) => 2,
            Err(_) => 1,
        });
    }
    let run = if std::env::args().any(|arg| arg == "--settings-ui") {
        desktop::run_settings
    } else {
        desktop::run
    };
    if let Err(error) = run() {
        report(&format!("LTAC를 시작할 수 없습니다.\n\n{error:#}"));
        std::process::exit(1);
    }
}
fn report(error: &str) {
    let message: Vec<u16> = format!("{error}\0").encode_utf16().collect();
    let title: Vec<u16> = "LTAC\0".encode_utf16().collect();
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            windows_sys::Win32::UI::WindowsAndMessaging::MB_OK
                | windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
        );
    }
}
