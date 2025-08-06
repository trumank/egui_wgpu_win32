mod egui;
mod window;

pub use window::{Window, WindowConfig, cleanup_windows};

pub fn pump_events() {
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let mut msg = std::mem::zeroed();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
