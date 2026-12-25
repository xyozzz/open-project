// Stops a console window opening behind the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;

const TABS: [&str; 6] = ["Home", "View", "Project", "Allocation", "BIM", "Format"];

struct App {
    tab: &'static str,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                // These do nothing yet.
                ui.menu_button("File", |ui| {
                    for item in ["New", "Open", "Save", "Settings"] {
                        let _ = ui.button(item);
                    }
                });
                for tab in TABS {
                    ui.selectable_value(&mut self.tab, tab, tab);
                }
            });
        });
    }
}

fn main() -> eframe::Result {
    eframe::run_native(
        "Open Project",
        eframe::NativeOptions::default(),
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::Theme::Light);
            Ok(Box::new(App { tab: "Home" }))
        }),
    )
}
