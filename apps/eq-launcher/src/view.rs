use eframe::egui::{self, Color32, RichText, Ui};
use eq_install::{Report, State};
use std::path::PathBuf;

pub const GOLD: Color32 = Color32::from_rgb(240, 201, 130);
pub const MINT: Color32 = Color32::from_rgb(129, 220, 191);
pub const MUTED: Color32 = Color32::from_rgb(168, 185, 203);
pub const PANEL: Color32 = Color32::from_rgb(26, 36, 49);
pub const INK: Color32 = Color32::from_rgb(15, 23, 34);

pub fn card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .corner_radius(10)
        .inner_margin(18)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            contents(ui);
        });
}

pub fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).strong().color(INK))
            .fill(GOLD)
            .corner_radius(6)
            .min_size(egui::vec2(132., 34.)),
    )
    .clicked()
}

pub fn folder(ui: &mut Ui, label: &str, path: &mut Option<PathBuf>) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized(
            [107., 30.],
            egui::Label::new(RichText::new(label).strong()).halign(egui::Align::Min),
        );
        let space = (ui.available_width() - 106.).max(80.);
        let text = path.as_ref().map_or_else(
            || "Choose a folder".to_string(),
            |p| p.display().to_string(),
        );
        ui.add_sized(
            [space, 30.],
            egui::Label::new(RichText::new(&text).color(MUTED))
                .truncate()
                .halign(egui::Align::Min),
        )
        .on_hover_text(&text);
        if ui.button("Browse…").clicked()
            && let Some(p) = rfd::FileDialog::new().set_title(label).pick_folder()
        {
            *path = Some(p);
            changed = true;
        }
    });
    changed
}

fn state(s: State) -> (&'static str, Color32) {
    match s {
        State::Verified => ("Verified", MINT),
        State::Missing => ("Missing", GOLD),
        State::SizeMismatch => ("Size differs", GOLD),
        State::HashMismatch => ("Hash differs", GOLD),
        State::Unreadable => ("Unreadable", Color32::LIGHT_RED),
        State::Customized => ("Customized", MUTED),
        State::Unexpected => ("Unlisted", MUTED),
        State::Excluded => ("Excluded", MUTED),
    }
}

pub fn report(ui: &mut Ui, report: &Report, added: usize) {
    if added != 0 {
        ui.colored_label(
            MINT,
            format!("Added {added} files and checked the installation again."),
        );
    }
    ui.horizontal_wrapped(|ui| {
        for s in [
            State::Verified,
            State::Missing,
            State::HashMismatch,
            State::SizeMismatch,
            State::Unreadable,
            State::Customized,
            State::Excluded,
            State::Unexpected,
        ] {
            let count = report.findings.iter().filter(|f| f.state == s).count();
            if count > 0 {
                let (label, color) = state(s);
                ui.label(
                    RichText::new(format!("{label}  {count}   "))
                        .color(color)
                        .strong(),
                );
            }
        }
    });
    ui.add_space(8.);
    let items: Vec<_> = report
        .findings
        .iter()
        .filter(|f| !matches!(f.state, State::Unexpected | State::Excluded))
        .collect();
    egui::ScrollArea::vertical()
        .max_height(240.)
        .show_rows(ui, 21., items.len(), |ui, range| {
            for i in range {
                let (label, color) = state(items[i].state);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [105., 21.],
                        egui::Label::new(RichText::new(label).color(color))
                            .halign(egui::Align::Min),
                    );
                    ui.add(egui::Label::new(&items[i].path).truncate())
                        .on_hover_text(&items[i].path);
                });
            }
        });
}
