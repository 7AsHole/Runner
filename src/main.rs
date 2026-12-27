#![windows_subsystem = "windows"]
use runner::ui;
fn main() -> eframe::Result<()> {
    eframe::run_native(
        "Runner",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_inner_size([1080., 720.])
                .with_min_inner_size([900., 560.]),
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(ui::Runner::new(cc)))),
    )
}
