use eframe::egui::{self, Color32, RichText, Ui};
use eq_install::{
    State,
    repair::{Plan, graphics},
};
use std::path::{Path, PathBuf};

pub const TITANIUM_CLIENT: &str = "Titanium Client";
pub const MA_CLIENT: &str = "MA Client";
pub const BUTTON_HEIGHT: f32 = 30.;

pub const GOLD: Color32 = Color32::from_rgb(240, 201, 130);
pub const MINT: Color32 = Color32::from_rgb(129, 220, 191);
pub const MUTED: Color32 = Color32::from_rgb(168, 185, 203);
pub const PANEL: Color32 = Color32::from_rgb(26, 36, 49);
const LABEL_PANEL: Color32 = Color32::from_rgb(20, 29, 41);
const PANEL_EDGE: Color32 = Color32::from_rgb(44, 61, 79);
const LABEL_WIDTH: f32 = 120.;
const COLUMN_PADDING: f32 = 12.;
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
        s.spacing.interact_size.y = BUTTON_HEIGHT;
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
    file_issues(
        ui,
        plan.additions(),
        plan.replacements(),
        plan.backup_bytes(),
        plan.unresolved(),
    );
    if !plan.additions().is_empty() || !plan.replacements().is_empty() {
        storage(ui, plan.budgets(), plan.space_error());
    }
}

pub fn torrent_issues(ui: &mut Ui, preview: &mut crate::torrents::Preview) {
    let plan = &preview.plan;
    file_issues(
        ui,
        plan.additions(),
        plan.replacements(),
        plan.backup_bytes(),
        plan.unresolved(),
    );
    if !plan.additions().is_empty() {
        ui.label(format!(
            "{} torrent layers · {:.1} MB of files",
            preview.layers,
            plan.bytes() as f64 / 1e6
        ));
        storage(ui, plan.budgets(), plan.space_error());
        ui.label(preview.names.join(", "));
        ui.horizontal_wrapped(|ui| {
            ui.label("This download");
            transfer_fields(ui, &mut preview.settings, u32::MAX / 1_000_000);
        });
    }
}

/// Report a committed edit. Writing settings on every pixel of a drag
/// would cause needless disk activity and freeze intermediate values.
pub fn transfer_fields(
    ui: &mut Ui,
    limits: &mut eq_install::transfers::Settings,
    max: u32,
) -> bool {
    let speed = ui.label("Download");
    let rate = ui
        .add_sized(
            [91., BUTTON_HEIGHT],
            egui::DragValue::new(&mut limits.max_download_mb_per_sec)
                .range(0..=max)
                .update_while_editing(false)
                .custom_formatter(|value, _| {
                    if value == 0. {
                        "Unlimited".into()
                    } else {
                        format!("{value:.0} MB/s")
                    }
                })
                .custom_parser(|s| {
                    let s = s.trim();
                    if s.eq_ignore_ascii_case("unlimited") {
                        Some(0.)
                    } else {
                        s.trim_end_matches("MB/s")
                            .trim()
                            .parse::<u32>()
                            .ok()
                            .map(f64::from)
                    }
                }),
        )
        .labelled_by(speed.id)
        .on_hover_text("Download speed in MB/s. Enter 0 for unlimited.");
    ui.add_space(8.);
    let label = ui.label("Torrent peers");
    let peers = ui
        .add_sized(
            [56., BUTTON_HEIGHT],
            egui::DragValue::new(&mut limits.max_torrent_connections)
                .range(1..=eq_install::transfers::MAX_CONNECTIONS)
                .update_while_editing(false),
        )
        .labelled_by(label.id)
        .on_hover_text("Maximum simultaneous torrent connections.");
    [rate, peers]
        .into_iter()
        .any(|r| r.drag_stopped() || r.changed() && !r.dragged())
}

fn replacements(ui: &mut Ui, files: &[eq_install::Entry], backup: u64) {
    if files.is_empty() {
        return;
    }
    ui.colored_label(
        GOLD,
        format!("Back up and replace {} modified files", files.len()),
    );
    ui.label(format!(
        "Keep {} of originals in a .eq-launcher-repair- folder inside this installation.",
        capacity(backup)
    ));
    egui::ScrollArea::vertical()
        .id_salt("replace")
        .max_height(110.)
        .show_rows(ui, 22., files.len(), |ui, range| {
            for file in &files[range] {
                let text = format!("{}    {} bytes", file.path, file.size);
                ui.add(egui::Label::new(&text).truncate())
                    .on_hover_text(text);
            }
        });
}

fn file_issues(
    ui: &mut Ui,
    requested: &[eq_install::Entry],
    modified: &[eq_install::Entry],
    backup: u64,
    skipped: &[String],
) {
    let replace: std::collections::HashSet<_> = modified.iter().map(|f| &f.path).collect();
    let missing: Vec<_> = requested
        .iter()
        .filter(|f| !replace.contains(&f.path))
        .collect();
    ui.strong("Repair preview");
    if modified.is_empty() {
        ui.label("No changes yet. Existing files will stay in place.");
    } else {
        ui.label("No files have changed. Clear Include damaged files to skip replacements.");
        replacements(ui, modified, backup);
    }
    if missing.is_empty() && skipped.is_empty() && modified.is_empty() {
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
    }
}

pub fn confirm_torrent(
    ctx: &egui::Context,
    preview: &crate::torrents::Preview,
    target: &Path,
) -> Option<bool> {
    confirmation(ctx, "Download and repair", |ui| {
        let plan = &preview.plan;
        ui.heading("Download and repair these files?");
        ui.label(format!(
            "Add {} missing files. Download {:.1} MB from {} public torrents.",
            plan.additions().len() - plan.replacements().len(),
            plan.bytes() as f64 / 1e6,
            preview.layers
        ));
        replacements(ui, plan.replacements(), plan.backup_bytes());
        ui.label(display_path(&target.display().to_string()));
        ui.label("The tracker, DHT and peers can see your IP address and which torrents you request. Downloads never upload game files. Seeding is a separate setting under More.");
        if let Some(peer) = preview.peer {
            ui.label(format!("This test build also connects to LAN seed {peer}."));
        }
        ui.label("If you cancel, completed repairs will stay in place.");
        if !plan.unresolved().is_empty() {
            ui.colored_label(
                GOLD,
                format!("{} issues will remain unresolved.", plan.unresolved().len()),
            );
        }
    })
}

pub fn confirm_repair(
    ctx: &egui::Context,
    plan: &Plan,
    target: &Path,
    donor: &Path,
) -> Option<bool> {
    let action = if plan.replacements().is_empty() {
        "Add verified files"
    } else {
        "Back up and repair"
    };
    confirmation(ctx, action, |ui| {
        ui.heading("Apply this repair?");
        ui.label(format!(
            "Add {} missing files. Copy {} bytes in total.",
            plan.additions().len(),
            plan.bytes()
        ));
        replacements(ui, plan.replacements(), plan.backup_bytes());
        egui::ScrollArea::vertical()
            .id_salt("donor-paths")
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

fn panel() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke((1., PANEL_EDGE))
        .corner_radius(9)
        .inner_margin(14)
}

pub fn card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    panel().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        contents(ui);
    });
}

/// Paint behind the labels once the actual height of all wrapped rows is known.
pub fn form_card(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    let frame = panel();
    frame.show(ui, |ui| {
        let backdrop = ui.painter().add(egui::Shape::Noop);
        ui.set_min_width(ui.available_width());
        contents(ui);
        let content = ui.min_rect();
        let mut labels = frame.widget_rect(content).shrink(frame.stroke.width);
        labels.max.x = content.left() + LABEL_WIDTH + COLUMN_PADDING;
        let radius = egui::CornerRadius {
            nw: 8,
            sw: 8,
            ne: 0,
            se: 0,
        };
        ui.painter().set(
            backdrop,
            egui::Shape::Vec(vec![
                egui::Shape::rect_filled(labels, radius, LABEL_PANEL),
                egui::Shape::line_segment(
                    [labels.right_top(), labels.right_bottom()],
                    (1., PANEL_EDGE),
                ),
            ]),
        );
    });
}

// Reserve icon space in the link so the symbol and label form one target.
fn navigation_link(
    ui: &mut Ui,
    label: &str,
    leading: f32,
    trailing: f32,
    enabled: bool,
) -> (egui::Response, egui::Stroke) {
    let color = ui.visuals().hyperlink_color;
    let link = ui.add_enabled(enabled, |ui: &mut Ui| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let text = ui.painter().layout_no_wrap(label.to_owned(), font, color);
        let size = text.size() + egui::vec2(leading + trailing, 0.);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Link, ui.is_enabled(), label)
        });
        let start = rect.left_top() + egui::vec2(leading, 0.);
        if response.hovered() || response.has_focus() {
            ui.painter().hline(
                start.x..=start.x + text.size().x,
                rect.bottom(),
                (1., color),
            );
        }
        ui.painter().galley(start, text, color);
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    });
    let stroke = egui::Stroke::new(
        1.5,
        if enabled {
            color
        } else {
            color.gamma_multiply(0.5)
        },
    );
    (link, stroke)
}

pub fn more_menu(ui: &mut Ui, enabled: bool, contents: impl FnOnce(&mut Ui)) {
    let (link, stroke) = navigation_link(ui, "More", 0., 19., enabled);
    let center = link.rect.right_center() - egui::vec2(6., 0.);
    ui.painter().add(egui::Shape::line(
        vec![
            center + egui::vec2(-4.5, -2.),
            center + egui::vec2(0., 2.5),
            center + egui::vec2(4.5, -2.),
        ],
        stroke,
    ));
    if enabled {
        egui::Popup::menu(&link)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(5.)
            .show(contents);
    }
}

pub fn back_link(ui: &mut Ui, to_play: bool, enabled: bool) -> bool {
    let label = if to_play {
        "Back to Play"
    } else {
        "Back to launcher"
    };
    let (link, stroke) = navigation_link(ui, label, 21., 0., enabled);
    let tip = link.rect.left_center() + egui::vec2(1., 0.);
    ui.painter()
        .line_segment([tip, tip + egui::vec2(13., 0.)], stroke);
    ui.painter().add(egui::Shape::line(
        vec![tip + egui::vec2(5., -5.), tip, tip + egui::vec2(5., 5.)],
        stroke,
    ));
    link.clicked()
}

pub fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).strong().color(INK))
            .fill(GOLD)
            .corner_radius(6)
            .min_size(egui::vec2(132., BUTTON_HEIGHT)),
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
    ui.horizontal_top(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = COLUMN_PADDING * 2.;
        ui.allocate_ui_with_layout(
            egui::vec2(LABEL_WIDTH, ui.spacing().interact_size.y),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.set_min_width(LABEL_WIDTH);
                if !label.is_empty() {
                    ui.strong(label);
                }
            },
        );
        ui.spacing_mut().item_spacing.x = spacing;
        ui.vertical(contents).inner
    })
    .inner
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_FOLDERS: std::cell::RefCell<std::collections::VecDeque<PathBuf>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

fn pick_folder(_label: &str) -> Option<PathBuf> {
    #[cfg(test)]
    {
        TEST_FOLDERS.with(|q| q.borrow_mut().pop_front())
    }
    #[cfg(not(test))]
    {
        rfd::FileDialog::new().set_title(_label).pick_folder()
    }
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
                egui::vec2(space, BUTTON_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(space);
                    ui.add(egui::Label::new(RichText::new(&text).color(MUTED)).truncate())
                        .on_hover_text(&text);
                },
            );
            if ui
                .add_sized([90., BUTTON_HEIGHT], egui::Button::new("Browse"))
                .clicked()
                && let Some(p) = pick_folder(label)
            {
                *path = Some(p);
                changed = true;
            }
        })
    });
    changed
}

#[test]
fn primary_and_secondary_buttons_share_vertical_bounds() {
    let ctx = egui::Context::default();
    theme(&ctx);
    let mut secondary = egui::Rect::NOTHING;
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.horizontal(|ui| {
            secondary = ui.button("Not now").rect;
            primary(ui, "Save choice", true);
        });
    });
    out.textures_delta.clear();
    let primary = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == GOLD => Some(r.rect),
            _ => None,
        })
        .expect("primary button");
    assert_eq!(secondary.height(), BUTTON_HEIGHT);
    assert_eq!(primary.y_range(), secondary.y_range());
}

#[test]
fn split_panel_keeps_labels_and_values_aligned_across_row_heights() {
    let ctx = egui::Context::default();
    theme(&ctx);
    for width in [545., 640.] {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(width);
            form_card(ui, |ui| {
                field(ui, "Installation health", |ui| {
                    ui.label("Verified");
                    ui.label("Details");
                });
                field(ui, "Media", |ui| ui.label("Archive"));
            });
        });
        out.textures_delta.clear();
        let text = |name: &str| {
            out.shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {name}"))
        };
        let long = text("Installation health");
        let short = text("Media");
        assert!((long.right() - short.right()).abs() < 2.);
        assert!(long.height() < 24.);
        assert!((text("Verified").left() - text("Archive").left()).abs() < 2.);
        let panel = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Vec(v) => v.iter().find_map(|item| match item {
                    egui::Shape::Rect(r) if r.fill == LABEL_PANEL => Some(r.rect),
                    _ => None,
                }),
                _ => None,
            })
            .expect("label background");
        assert!(panel.contains_rect(long) && panel.contains_rect(short));
        assert!(panel.right() < text("Details").left());
    }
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
