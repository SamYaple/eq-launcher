use eframe::egui::{self, Color32, RichText, Ui};
use eq_install::{
    State,
    repair::{Plan, graphics},
};
use std::path::{Path, PathBuf};

pub const GOLD: Color32 = Color32::from_rgb(240, 201, 130);
pub const MINT: Color32 = Color32::from_rgb(129, 220, 191);
pub const MUTED: Color32 = Color32::from_rgb(168, 185, 203);
pub const PANEL: Color32 = Color32::from_rgb(26, 36, 49);
pub const INK: Color32 = Color32::from_rgb(15, 23, 34);

pub fn theme(ctx: &egui::Context) {
    use egui::{FontId, Stroke, TextStyle, vec2};
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|s| {
        for (kind, size) in [
            (TextStyle::Body, 14.),
            (TextStyle::Button, 14.),
            (TextStyle::Heading, 22.),
            (TextStyle::Small, 12.),
        ] {
            s.text_styles.insert(kind, FontId::proportional(size));
        }
        s.spacing.item_spacing = vec2(8., 6.);
        s.spacing.icon_spacing = 8.;
        s.spacing.button_padding = vec2(11., 5.);
        s.spacing.interact_size.y = 28.;
        s.spacing.window_margin = egui::Margin::same(16);
        let v = &mut s.visuals;
        let rgb = Color32::from_rgb;
        v.window_fill = PANEL;
        v.panel_fill = INK;
        v.extreme_bg_color = INK;
        v.hyperlink_color = MINT;
        v.weak_text_color = Some(MUTED);
        v.selection.bg_fill = rgb(25, 94, 101);
        v.selection.stroke = Stroke::new(1.5, MINT);
        v.window_stroke = Stroke::new(1., rgb(68, 88, 109));
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke.color = rgb(229, 235, 242);
        w.noninteractive.bg_stroke = Stroke::new(1., rgb(50, 68, 86));
        for (widget, bg, edge) in [
            (&mut w.inactive, rgb(37, 53, 71), rgb(83, 108, 131)),
            (&mut w.hovered, rgb(49, 73, 92), rgb(119, 160, 180)),
            (&mut w.active, rgb(36, 86, 93), MINT),
            (&mut w.open, rgb(33, 72, 82), MINT),
        ] {
            widget.bg_fill = bg;
            widget.weak_bg_fill = bg;
            widget.bg_stroke = Stroke::new(1., edge);
            widget.fg_stroke.color = rgb(239, 244, 249);
            widget.corner_radius = 5.into();
        }
    });
}

fn capacity(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GiB", bytes as f64 / (1_u64 << 30) as f64)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1_u64 << 20) as f64)
    }
}

/// Show the peak across all phases before enabling the install action.
pub fn storage(
    ui: &mut Ui,
    volumes: &[eq_install::space::VolumeBudget],
    error: Option<&str>,
) -> bool {
    use eq_install::space::Stage;
    if let Some(message) = error {
        ui.colored_label(GOLD, message);
        ui.label("Free up space or choose another folder, then preview again.");
        return false;
    }
    for volume in volumes {
        let stage = match volume.stage {
            Stage::Download => "download",
            Stage::ExtractIsos => "disc extraction",
            Stage::StageCabinets => "installer archives",
            Stage::Install => "installation",
        };
        let path = volume.directory.display().to_string();
        let label = display_path(&path);
        ui.add(egui::Label::new(RichText::new(&label).color(MUTED)).truncate())
            .on_hover_text(label);
        ui.colored_label(
            MINT,
            format!(
                "{} needed at peak during {stage}   /   {} available",
                capacity(volume.required),
                capacity(volume.available)
            ),
        );
    }
    !volumes.is_empty()
}

fn display_path(path: &str) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    }
}

pub fn repair_issues(ui: &mut Ui, plan: &Plan) {
    let missing = plan.additions();
    let skipped = plan.unresolved();
    ui.strong("Repair preview");
    ui.label("No changes yet. Existing files will stay in place.");
    if missing.is_empty() && skipped.is_empty() {
        ui.colored_label(MINT, "No repairs needed for this selection.");
        return;
    }
    if !skipped.is_empty() {
        ui.colored_label(GOLD, format!("Cannot repair ({})", skipped.len()));
        egui::ScrollArea::vertical()
            .id_salt("unresolved")
            .max_height(115.)
            .show_rows(ui, 22., skipped.len(), |ui, range| {
                for reason in &skipped[range] {
                    ui.add(egui::Label::new(reason).truncate())
                        .on_hover_text(reason);
                }
            });
    }
    if !missing.is_empty() {
        ui.colored_label(
            MINT,
            format!("Missing files ready to add ({})", missing.len()),
        );
        egui::ScrollArea::vertical()
            .id_salt("missing")
            .max_height(150.)
            .show_rows(ui, 22., missing.len(), |ui, range| {
                for file in &missing[range] {
                    let line = format!("{}    {} bytes", file.path, file.size);
                    ui.add(egui::Label::new(&line).truncate())
                        .on_hover_text(line);
                }
            });
        storage(ui, plan.budgets(), plan.space_error());
    }
}

pub fn confirm_repair(
    ctx: &egui::Context,
    plan: &Plan,
    target: &Path,
    donor: &Path,
) -> Option<bool> {
    confirmation(ctx, "Add verified files", |ui| {
        ui.heading("Add the missing files?");
        ui.label(format!(
            "Copy {} verified files ({} bytes). Existing files will not be replaced or deleted.",
            plan.additions().len(),
            plan.bytes()
        ));
        egui::ScrollArea::vertical()
            .max_height(150.)
            .show(ui, |ui| {
                for (label, path) in [("From", donor), ("To", target)] {
                    ui.strong(label);
                    ui.label(display_path(&path.display().to_string()));
                }
            });
        if !plan.unresolved().is_empty() {
            ui.colored_label(
                GOLD,
                format!(
                    "Issues that will remain unresolved: {}",
                    plan.unresolved().len()
                ),
            );
        }
    })
}

pub fn texture_list(ui: &mut Ui, plan: &graphics::Plan) {
    egui::ScrollArea::vertical()
        .id_salt("graphics files")
        .max_height(140.)
        .show(ui, |ui| {
            for change in plan.changes() {
                ui.label(change);
            }
        });
}

pub fn confirm_graphics(
    ctx: &egui::Context,
    plan: &graphics::Plan,
    donor: Option<&Path>,
) -> Option<bool> {
    confirmation(ctx, "Apply graphics change", |ui| {
        ui.heading("Replace the active textures?");
        ui.label("Close the game first. The launcher will verify and save the originals before copying textures into place.");
        ui.strong("Installation");
        ui.label(display_path(&plan.target().display().to_string()));
        if let Some(path) = donor {
            ui.strong("Source for uncached packs");
            ui.label(display_path(&path.display().to_string()));
        }
        texture_list(ui, plan);
    })
}

pub fn confirmation(
    ctx: &egui::Context,
    action: &str,
    details: impl FnOnce(&mut Ui),
) -> Option<bool> {
    let id = egui::Id::new(("confirmation", action));
    let opening = ctx.memory(|mem| mem.top_modal_layer().is_none());
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width(430.);
        egui::ScrollArea::vertical()
            .max_height((ctx.content_rect().height() - 108.).max(100.))
            .show(ui, details);
        ui.separator();
        ui.horizontal(|ui| {
            let cancel = ui.button("Cancel");
            if opening {
                cancel.request_focus();
            }
            let add = ui.button(action);
            if cancel.clicked() {
                Some(false)
            } else if add.clicked() && !add.double_clicked() && !add.triple_clicked() {
                Some(true)
            } else {
                None
            }
        })
        .inner
    });
    if modal.should_close() {
        Some(false)
    } else if modal.is_top_modal && !modal.any_popup_open {
        modal.inner
    } else {
        None
    }
}

#[test]
fn unc_volume_keeps_its_network_prefix() {
    assert_eq!(display_path(r"\\?\UNC\host\share\EQ"), r"\\host\share\EQ");
    assert_eq!(display_path(r"\\?\C:\EQ"), r"C:\EQ");
}

pub fn card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke((1., Color32::from_rgb(44, 61, 79)))
        .corner_radius(9)
        .inner_margin(14)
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

pub fn choice(ui: &mut Ui, selected: bool, label: impl Into<egui::WidgetText>) -> egui::Response {
    let text: egui::WidgetText = label.into();
    let mut button = egui::Button::new(text).selected(selected).frame(true);
    if selected {
        button = button.stroke((1., MINT));
    }
    ui.add(button)
}

/// Start every value at the same offset, including wrapped option rows.
pub fn field<R>(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    const WIDTH: f32 = 136.;
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(WIDTH, ui.spacing().interact_size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(WIDTH);
                ui.strong(format!("{label}:"));
            },
        );
        ui.vertical(contents).inner
    })
    .inner
}

pub fn folder(ui: &mut Ui, label: &str, path: &mut Option<PathBuf>) -> bool {
    let mut changed = false;
    field(ui, label, |ui| {
        ui.horizontal(|ui| {
            let space = (ui.available_width() - 98.).max(80.);
            let text = path.as_ref().map_or_else(
                || "Choose a folder".to_string(),
                |p| p.display().to_string(),
            );
            ui.allocate_ui_with_layout(
                egui::vec2(space, 30.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(space);
                    ui.add(egui::Label::new(RichText::new(&text).color(MUTED)).truncate())
                        .on_hover_text(&text);
                },
            );
            if ui
                .add_sized([90., 30.], egui::Button::new("Browse"))
                .clicked()
                && let Some(p) = rfd::FileDialog::new().set_title(label).pick_folder()
            {
                *path = Some(p);
                changed = true;
            }
        })
    });
    changed
}

pub fn state(s: State) -> (&'static str, Color32) {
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
