use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use tracing::{debug, error, info};
use windows::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::*, UI::WindowsAndMessaging::*,
};
use windows::core::*;

use crate::egui::EguiState;

#[derive(Debug, Clone)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub resizable: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "Injected Window".to_string(),
            width: 800,
            height: 600,
            resizable: true,
        }
    }
}

struct WindowState {
    egui_state: Option<Rc<RefCell<crate::egui::EguiState>>>,
    is_open: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<*mut core::ffi::c_void, WindowState>> = Default::default();
}

pub struct Window {
    hwnd: HWND,
}
impl Window {
    // Create and show the window
    pub fn new(config: WindowConfig) -> Result<Self> {
        unsafe {
            let hinstance = GetModuleHandleW(None)?;

            let window_class = w!("InjectedWindow");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: hinstance.into(),
                lpszClassName: window_class,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut std::ffi::c_void),
                ..Default::default()
            };

            let atom = RegisterClassW(&wc);
            if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_win32());
            }

            let title = HSTRING::from(&config.title);
            let window_style = if config.resizable {
                WS_OVERLAPPEDWINDOW
            } else {
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
            };

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                window_class,
                &title,
                window_style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                config.width as i32,
                config.height as i32,
                None,
                None,
                Some(hinstance.into()),
                None,
            )?;

            WINDOWS.with_borrow_mut(|windows| {
                windows.insert(
                    hwnd.0,
                    WindowState {
                        egui_state: None,
                        is_open: true,
                    },
                );
            });

            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = UpdateWindow(hwnd);

            // Initialize egui
            let egui_state = match crate::egui::EguiState::new(hwnd, config.width, config.height) {
                Ok(egui_state) => egui_state,
                Err(e) => {
                    error!("Failed to initialize egui: {}", e);
                    return Err(Error::from_win32());
                }
            };

            WINDOWS.with_borrow_mut(|windows| {
                if let Some(state) = windows.get_mut(&hwnd.0) {
                    state.egui_state = Some(Rc::new(RefCell::new(egui_state)));
                }
            });

            info!("Window created successfully with handle: {:?}", hwnd);
            Ok(Self { hwnd })
        }
    }

    pub fn is_open(&self) -> bool {
        WINDOWS.with_borrow(|windows| {
            windows
                .get(&self.hwnd.0)
                .map(|state| state.is_open)
                .unwrap_or(false)
        })
    }

    pub fn tick<F>(&mut self, ui_func: F) -> bool
    where
        F: FnMut(&egui::Context),
    {
        WINDOWS.with_borrow(|windows| {
            if let Some(state) = windows.get(&self.hwnd.0) {
                if !state.is_open {
                    return false;
                }

                if let Some(egui_state) = &state.egui_state {
                    match egui_state.borrow_mut().render_frame(ui_func) {
                        Ok(should_continue) => should_continue,
                        Err(e) => {
                            tracing::error!("Failed to render frame: {}", e);
                            false
                        }
                    }
                } else {
                    true
                }
            } else {
                false
            }
        })
    }
}

// Cleanup function
pub fn cleanup_windows() {
    WINDOWS.with_borrow_mut(|win| {
        for (hwnd, mut state) in std::mem::take(win) {
            if let Some(egui_state) = state.egui_state.take() {
                Rc::into_inner(egui_state)
                    .unwrap()
                    .into_inner()
                    .cleanup_egui();
            }
            unsafe {
                DestroyWindow(HWND(hwnd)).ok();
            }
        }
    });
}

// Window procedure for handling messages
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let this_window = WINDOWS.with_borrow(|state| state.contains_key(&hwnd.0));
        if !this_window {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        // Try to handle with egui first
        let handled = WINDOWS.with_borrow(|windows| {
            if let Some(state) = windows.get(&hwnd.0) {
                if let Some(egui_state) = &state.egui_state {
                    EguiState::handle_window_message(egui_state.clone(), hwnd, msg, wparam, lparam)
                } else {
                    false
                }
            } else {
                false
            }
        });

        if handled {
            // egui consumed the event
            LRESULT(0)
        } else {
            match msg {
                WM_SIZE => {
                    let width = (lparam.0 & 0xFFFF) as u32;
                    let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    debug!("Window resized to {}x{}", width, height);

                    WINDOWS.with_borrow(|windows| {
                        if let Some(state) = windows.get(&hwnd.0)
                            && let Some(egui_state) = &state.egui_state
                            && let Err(e) = egui_state.borrow_mut().resize_surface(width, height)
                        {
                            error!("Failed to resize egui surface: {}", e);
                        }
                    });

                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
                WM_DESTROY => {
                    info!("Window destroyed");
                    // Mark window as closed and cleanup egui resources
                    WINDOWS.with_borrow_mut(|windows| {
                        if let Some(mut state) = windows.remove(&hwnd.0) {
                            state.is_open = false;
                            if let Some(egui_state) = state.egui_state.take() {
                                Rc::into_inner(egui_state)
                                    .unwrap()
                                    .into_inner()
                                    .cleanup_egui();
                            }
                        }
                    });
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }
}
