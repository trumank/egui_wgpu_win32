use egui_wgpu_win32::{Window, WindowConfig};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let mut app1 = Window::new(WindowConfig {
        title: "Basic egui Example 1".to_string(),
        width: 600,
        height: 400,
        resizable: true,
    })?;

    let mut app2 = Window::new(WindowConfig {
        title: "Basic egui Example 2".to_string(),
        width: 600,
        height: 400,
        resizable: true,
    })?;

    println!("Window created! Starting main loop...");

    let mut input = "".to_string();

    // Main application loop
    while app1.is_open() || app2.is_open() {
        // Process Windows messages for input handling
        egui_wgpu_win32::pump_events();

        app1.tick(|ctx| {
            egui::Window::new("Hello World")
                .default_width(300.0)
                .show(ctx, |ui| {
                    ui.heading("Welcome to egui-injection!");
                    ui.separator();

                    ui.label("This is a basic example showing how to use");
                    ui.label("the egui-injection library for creating");
                    ui.label("debug GUIs in injected applications.");

                    if ui.button("Click me!").clicked() {
                        println!("Button was clicked!");
                    }

                    ui.text_edit_singleline(&mut input);

                    ui.separator();
                    ui.label("Close the window to exit the application.");
                });
        });

        app2.tick(|ctx| {
            egui::Window::new("Hello World")
                .default_width(300.0)
                .show(ctx, |ui| {
                    ui.label("Hello2");
                });
        });

        // Wait for VBlank to sync with display refresh rate
        unsafe {
            use windows::Win32::Graphics::Dwm::DwmFlush;
            DwmFlush().ok();
        }
    }

    println!("Application closing...");
    Ok(())
}
