use anyhow::Result;
use egui::{Context, RawInput, ViewportId};
use raw_window_handle::{
    DisplayHandle, HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    Win32WindowHandle, WindowHandle,
};
use std::{cell::RefCell, num::NonZeroIsize, rc::Rc};
use tracing::{debug, info};
use wgpu::{Device, Queue, Surface, SurfaceConfiguration};
use windows::Win32::{
    Foundation::*, System::DataExchange::*, System::Ole::*, UI::WindowsAndMessaging::*,
};

struct WindowWrapper(HWND);

unsafe impl Send for WindowWrapper {}
unsafe impl Sync for WindowWrapper {}

impl HasWindowHandle for WindowWrapper {
    fn window_handle(&self) -> Result<WindowHandle<'_>, raw_window_handle::HandleError> {
        let mut handle =
            Win32WindowHandle::new(std::num::NonZeroIsize::new(self.0.0 as isize).unwrap());
        let hinstance =
            NonZeroIsize::new(unsafe { GetWindowLongPtrW(self.0, GWLP_HINSTANCE) }).unwrap();
        handle.hinstance = Some(hinstance);
        let raw = RawWindowHandle::Win32(handle);
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

impl HasDisplayHandle for WindowWrapper {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, raw_window_handle::HandleError> {
        use raw_window_handle::WindowsDisplayHandle;
        let handle = WindowsDisplayHandle::new();
        let raw = RawDisplayHandle::Windows(handle);
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

fn set_clipboard_text(text: &str) -> anyhow::Result<()> {
    use windows::Win32::System::Memory::*;
    unsafe {
        if OpenClipboard(Some(HWND(std::ptr::null_mut()))).is_ok() {
            let _ = EmptyClipboard();

            let wide_string: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let size = wide_string.len() * 2;

            let handle = GlobalAlloc(GMEM_MOVEABLE, size)?;
            let ptr = GlobalLock(handle);

            std::ptr::copy_nonoverlapping(wide_string.as_ptr(), ptr as *mut u16, wide_string.len());
            let _ = GlobalUnlock(handle);

            // Transfer ownership to clipboard - don't free the handle
            let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(handle.0)));
            let _ = CloseClipboard();
        }
    }
    Ok(())
}

fn get_clipboard_text() -> anyhow::Result<String> {
    use windows::Win32::System::Memory::*;
    unsafe {
        if OpenClipboard(Some(HWND(std::ptr::null_mut()))).is_ok() {
            let handle = GetClipboardData(CF_UNICODETEXT.0 as u32)?;
            if handle.is_invalid() {
                let _ = CloseClipboard();
                return Ok(String::new());
            }

            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal);
            let wide_ptr = ptr as *const u16;
            let mut len = 0;
            while *wide_ptr.add(len) != 0 {
                len += 1;
            }

            let wide_slice = std::slice::from_raw_parts(wide_ptr, len);
            let text = String::from_utf16_lossy(wide_slice);

            let _ = GlobalUnlock(hglobal);
            let _ = CloseClipboard();

            return Ok(text);
        }
    }
    Ok(String::new())
}

fn set_windows_cursor_if_changed(
    current_cursor: &mut egui::CursorIcon,
    new_cursor: egui::CursorIcon,
) {
    if *current_cursor == new_cursor {
        return;
    }

    *current_cursor = new_cursor;

    use windows::Win32::UI::WindowsAndMessaging::*;

    let cursor_id = match new_cursor {
        egui::CursorIcon::Default => Some(IDC_ARROW),
        egui::CursorIcon::Text => Some(IDC_IBEAM),
        egui::CursorIcon::PointingHand => Some(IDC_HAND),
        egui::CursorIcon::Grab => Some(IDC_HAND),
        egui::CursorIcon::Grabbing => Some(IDC_HAND),
        egui::CursorIcon::ResizeHorizontal => Some(IDC_SIZEWE),
        egui::CursorIcon::ResizeVertical => Some(IDC_SIZENS),
        egui::CursorIcon::ResizeNeSw => Some(IDC_SIZENESW),
        egui::CursorIcon::ResizeNwSe => Some(IDC_SIZENWSE),
        egui::CursorIcon::Wait => Some(IDC_WAIT),
        egui::CursorIcon::Crosshair => Some(IDC_CROSS),
        egui::CursorIcon::NotAllowed => Some(IDC_NO),
        egui::CursorIcon::Help => Some(IDC_HELP),
        egui::CursorIcon::Move => Some(IDC_SIZEALL),
        egui::CursorIcon::Copy => Some(IDC_ARROW),
        egui::CursorIcon::Alias => Some(IDC_ARROW),
        egui::CursorIcon::Progress => Some(IDC_APPSTARTING),
        egui::CursorIcon::NoDrop => Some(IDC_NO),
        egui::CursorIcon::None => None,
        _ => Some(IDC_ARROW),
    };

    unsafe {
        let cursor = cursor_id.map(|cursor_id| LoadCursorW(None, cursor_id).unwrap_or_default());
        SetCursor(cursor);
    }
}

pub struct EguiState {
    egui_ctx: Context,
    renderer: egui_wgpu::Renderer,
    surface: Surface<'static>,
    device: Device,
    queue: Queue,
    surface_config: SurfaceConfiguration,
    raw_input: RawInput,
    is_dragging: bool,
    max_texture_dimension: u32,
    start_time: std::time::Instant,
    last_frame_time: std::time::Instant,
    current_cursor: egui::CursorIcon,
}

fn get_current_modifiers() -> egui::Modifiers {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    unsafe {
        egui::Modifiers {
            alt: GetKeyState(VK_MENU.0 as i32) < 0,
            ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
            mac_cmd: false,
            command: GetKeyState(VK_CONTROL.0 as i32) < 0,
        }
    }
}

impl EguiState {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });

        // Create surface from HWND
        let wrapper = WindowWrapper(hwnd);
        let surface = instance.create_surface(wrapper)?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
        }))?;

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: None,
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::default(),
                trace: Default::default(),
            }))?;

        let max_texture_dimension = device.limits().max_texture_dimension_2d;

        let surface_caps = surface.get_capabilities(&adapter);
        let surface_format = surface_caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(surface_caps.formats[0]);

        let surface_config = SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width,
            height,
            present_mode: surface_caps.present_modes[0],
            alpha_mode: surface_caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };

        surface.configure(&device, &surface_config);

        let egui_ctx = Context::default();
        let renderer = egui_wgpu::Renderer::new(&device, surface_format, None, 1, false);

        let raw_input = RawInput {
            viewport_id: ViewportId::ROOT,
            ..Default::default()
        };

        let now = std::time::Instant::now();
        let egui_state = EguiState {
            egui_ctx,
            renderer,
            surface,
            device,
            queue,
            surface_config,
            raw_input,
            is_dragging: false,
            max_texture_dimension,
            start_time: now,
            last_frame_time: now,
            current_cursor: egui::CursorIcon::Default,
        };

        info!("egui initialized successfully");
        Ok(egui_state)
    }

    pub fn handle_window_message(
        self_: Rc<RefCell<Self>>,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let pos = {
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    egui::pos2(x, y)
                };

                let (button, pressed) = match msg {
                    WM_LBUTTONDOWN => (egui::PointerButton::Primary, true),
                    WM_LBUTTONUP => (egui::PointerButton::Primary, false),
                    WM_RBUTTONDOWN => (egui::PointerButton::Secondary, true),
                    WM_RBUTTONUP => (egui::PointerButton::Secondary, false),
                    _ => unreachable!(),
                };

                // Handle mouse capture for dragging
                if msg == WM_LBUTTONDOWN && button == egui::PointerButton::Primary {
                    self_.borrow_mut().is_dragging = true;
                    unsafe { SetCapture(hwnd) };
                } else if msg == WM_LBUTTONUP && button == egui::PointerButton::Primary {
                    self_.borrow_mut().is_dragging = false;
                    unsafe {
                        let _ = ReleaseCapture();
                    };
                }

                self_
                    .borrow_mut()
                    .raw_input
                    .events
                    .push(egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: get_current_modifiers(),
                    });
                true
            }
            WM_MOUSEMOVE => {
                // Windows provides client coordinates even when capture is active
                // They can be negative or exceed window bounds when mouse is outside
                let x = (lparam.0 & 0xFFFF) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let pos = egui::pos2(x, y);

                self_
                    .borrow_mut()
                    .raw_input
                    .events
                    .push(egui::Event::PointerMoved(pos));
                true
            }
            WM_KEYDOWN | WM_KEYUP => {
                let vk = wparam.0 as u32;
                let pressed = msg == WM_KEYDOWN;

                // Handle special Ctrl combinations only on key down
                if pressed {
                    let ctrl_state = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;

                    if ctrl_state {
                        // Check for Ctrl+V paste
                        if vk == VK_V.0 as u32
                            && let Ok(clipboard_text) = get_clipboard_text()
                            && !clipboard_text.is_empty()
                        {
                            self_
                                .borrow_mut()
                                .raw_input
                                .events
                                .push(egui::Event::Paste(clipboard_text));
                            return true;
                        }

                        // Check for Ctrl+C copy
                        if vk == VK_C.0 as u32 {
                            self_.borrow_mut().raw_input.events.push(egui::Event::Copy);
                            return true;
                        }

                        // Check for Ctrl+X cut
                        if vk == VK_X.0 as u32 {
                            self_.borrow_mut().raw_input.events.push(egui::Event::Cut);
                            return true;
                        }
                    }
                }

                if let Some(key) = virtual_keycode_to_egui_key(vk) {
                    self_.borrow_mut().raw_input.events.push(egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: get_current_modifiers(),
                    });
                    true
                } else {
                    false
                }
            }
            WM_CHAR => {
                let ch = char::from_u32(wparam.0 as u32);
                if let Some(ch) = ch {
                    if ch.is_control() {
                        return false;
                    }
                    self_
                        .borrow_mut()
                        .raw_input
                        .events
                        .push(egui::Event::Text(ch.to_string()));
                    true
                } else {
                    false
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let scroll_delta = egui::vec2(0.0, delta / WHEEL_DELTA as f32);

                self_
                    .borrow_mut()
                    .raw_input
                    .events
                    .push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: scroll_delta,
                        modifiers: get_current_modifiers(),
                    });
                true
            }
            _ => false,
        }
    }

    pub fn render_frame<F>(&mut self, ui_func: F) -> anyhow::Result<bool>
    where
        F: FnMut(&egui::Context),
    {
        let now = std::time::Instant::now();
        self.raw_input.time = Some(now.duration_since(self.start_time).as_secs_f64());
        self.raw_input.predicted_dt = now.duration_since(self.last_frame_time).as_secs_f32();
        self.last_frame_time = now;

        self.raw_input.screen_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(
                self.surface_config.width as f32,
                self.surface_config.height as f32,
            ),
        ));

        // Begin frame
        let output = self.egui_ctx.run(self.raw_input.take(), ui_func);

        // Handle platform output
        for command in &output.platform_output.commands {
            if let egui::output::OutputCommand::CopyText(text) = command
                && let Err(e) = set_clipboard_text(text)
            {
                debug!("Failed to set clipboard text: {}", e);
            }
        }

        // Handle cursor changes
        set_windows_cursor_if_changed(&mut self.current_cursor, output.platform_output.cursor_icon);

        // Render
        let surface_texture = self.surface.get_current_texture()?;
        let view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("egui encoder"),
            });

        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.surface_config.width, self.surface_config.height],
            pixels_per_point: 1.0,
        };

        let clipped_primitives = self
            .egui_ctx
            .tessellate(output.shapes, output.pixels_per_point);

        for (id, image_delta) in &output.textures_delta.set {
            self.renderer
                .update_texture(&self.device, &self.queue, *id, image_delta);
        }

        self.renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &clipped_primitives,
            &screen_descriptor,
        );

        let command_buffer = {
            let mut render_pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui render pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                })
                .forget_lifetime();

            self.renderer
                .render(&mut render_pass, &clipped_primitives, &screen_descriptor);
            drop(render_pass);
            encoder.finish()
        };

        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }

        self.queue.submit([command_buffer]);
        surface_texture.present();

        Ok(true)
    }

    pub fn resize_surface(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        let clamped_width = width.min(self.max_texture_dimension);
        let clamped_height = height.min(self.max_texture_dimension);

        if clamped_width != width || clamped_height != height {
            tracing::warn!(
                "Window size ({}, {}) exceeds max texture dimension {}, clamping to ({}, {})",
                width,
                height,
                self.max_texture_dimension,
                clamped_width,
                clamped_height
            );
        }

        self.surface_config.width = clamped_width;
        self.surface_config.height = clamped_height;
        self.surface.configure(&self.device, &self.surface_config);
        Ok(())
    }

    pub fn cleanup_egui(self) {
        // Wait for any pending operations to complete
        self.device.poll(wgpu::MaintainBase::Wait).unwrap();

        // The renderer and other resources will be automatically dropped
        // when egui_state goes out of scope
        drop(self);

        info!("egui cleanup completed");
    }
}

fn virtual_keycode_to_egui_key(vk: u32) -> Option<egui::Key> {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;

    match vk {
        v if v == VK_ESCAPE.0 as u32 => Some(egui::Key::Escape),
        v if v == VK_RETURN.0 as u32 => Some(egui::Key::Enter),
        v if v == VK_SPACE.0 as u32 => Some(egui::Key::Space),
        v if v == VK_BACK.0 as u32 => Some(egui::Key::Backspace),
        v if v == VK_DELETE.0 as u32 => Some(egui::Key::Delete),
        v if v == VK_TAB.0 as u32 => Some(egui::Key::Tab),
        v if v == VK_LEFT.0 as u32 => Some(egui::Key::ArrowLeft),
        v if v == VK_RIGHT.0 as u32 => Some(egui::Key::ArrowRight),
        v if v == VK_UP.0 as u32 => Some(egui::Key::ArrowUp),
        v if v == VK_DOWN.0 as u32 => Some(egui::Key::ArrowDown),
        v if v == VK_HOME.0 as u32 => Some(egui::Key::Home),
        v if v == VK_END.0 as u32 => Some(egui::Key::End),
        v if v == VK_PRIOR.0 as u32 => Some(egui::Key::PageUp),
        v if v == VK_NEXT.0 as u32 => Some(egui::Key::PageDown),
        v if (0x41..=0x5A).contains(&v) => Some(match char::from(v as u8) {
            'A' => egui::Key::A,
            'B' => egui::Key::B,
            'C' => egui::Key::C,
            'D' => egui::Key::D,
            'E' => egui::Key::E,
            'F' => egui::Key::F,
            'G' => egui::Key::G,
            'H' => egui::Key::H,
            'I' => egui::Key::I,
            'J' => egui::Key::J,
            'K' => egui::Key::K,
            'L' => egui::Key::L,
            'M' => egui::Key::M,
            'N' => egui::Key::N,
            'O' => egui::Key::O,
            'P' => egui::Key::P,
            'Q' => egui::Key::Q,
            'R' => egui::Key::R,
            'S' => egui::Key::S,
            'T' => egui::Key::T,
            'U' => egui::Key::U,
            'V' => egui::Key::V,
            'W' => egui::Key::W,
            'X' => egui::Key::X,
            'Y' => egui::Key::Y,
            'Z' => egui::Key::Z,
            _ => return None,
        }),
        v if (0x30..=0x39).contains(&v) => Some(match char::from(v as u8) {
            '0' => egui::Key::Num0,
            '1' => egui::Key::Num1,
            '2' => egui::Key::Num2,
            '3' => egui::Key::Num3,
            '4' => egui::Key::Num4,
            '5' => egui::Key::Num5,
            '6' => egui::Key::Num6,
            '7' => egui::Key::Num7,
            '8' => egui::Key::Num8,
            '9' => egui::Key::Num9,
            _ => return None,
        }),
        _ => None,
    }
}
