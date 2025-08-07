# egui-wgpu-win32

Lightweight backend for egui using wgpu targetting Win32 intended for running GUIs inside other processes and hooking into existing event loops.

Note: This is extremely hacked together, is surely broken in multiple ways, and lacks a significant number of features compared to winit. YMMV

## usage

```rust
use egui_wgpu_win32::{Window, WindowConfig};

fn main() -> anyhow::Result<()> {
    // Initialize logging
    tracing_subscriber::fmt::init();

    // Create a window
    let mut app = Window::new(WindowConfig {
        title: "My Debug GUI".to_string(),
        width: 600,
        height: 400,
        resizable: true,
    })?;

    // Main loop
    while app.is_open() {
        egui_wgpu_win32::pump_events();
        
        app.tick(|ctx| {
            egui::Window::new("Debug Panel")
                .show(ctx, |ui| {
                    ui.heading("Debug Information");
                    if ui.button("Action").clicked() {
                        // Handle button click
                    }
                });
        });
    }

    Ok(())
}
```
