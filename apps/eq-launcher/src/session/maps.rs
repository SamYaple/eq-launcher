//! Download selections are independent of MA map and graphics load orders.
use super::{Session, play};
use crate::{
    Catalog,
    view::{GOLD, MUTED, field},
};
use anyhow::{Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{Kind, manifest};

pub(super) struct Pack {
    id: String,
    label: String,
    graphics_files: Vec<eq_install::Entry>,
}

// Use the authenticated native profile, not this session's download checkboxes.
// A component's ID need not be the directory name the client expects.
fn options(catalog: &Catalog) -> Result<Vec<Pack>> {
    let maps = catalog
        .options
        .iter()
        .filter(|item| item.kind == Kind::Map && !item.graphics);
    let components: Vec<_> = maps.clone().map(|item| item.id.clone()).collect();
    if components.is_empty() {
        return Ok(Vec::new());
    }
    let selection = manifest::resolve(&catalog.bytes, &catalog.profile, &components)?;
    let mut packs: Vec<Pack> = Vec::new();
    for item in maps {
        for file in selection
            .files
            .iter()
            .filter(|file| file.kind == Kind::Map && file.component == item.id)
        {
            let Some((id, _)) = file
                .path
                .strip_prefix("maps/packs/")
                .and_then(|path| path.split_once('/'))
            else {
                continue;
            };
            if !packs.iter().any(|pack| pack.id == id) {
                packs.push(Pack {
                    id: id.to_owned(),
                    label: item.label.clone(),
                    graphics_files: vec![],
                });
            }
        }
    }
    Ok(packs)
}

fn graphics_options(catalog: &Catalog) -> Result<Vec<Pack>> {
    if catalog.single_graphics {
        return Ok(vec![]);
    }
    let items = catalog
        .options
        .iter()
        .filter(|item| item.graphics && item.kind == Kind::Skin);
    let ids: Vec<_> = items.clone().map(|item| item.id.clone()).collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let selection = manifest::resolve(&catalog.bytes, &catalog.profile, &ids)?;
    // The native manifest requires each graphics directory to match its component ID.
    let mut packs = vec![];
    for item in items {
        let files: Vec<_> = selection
            .files
            .iter()
            .filter(|file| file.component == item.id && file.kind == Kind::Skin)
            .cloned()
            .collect();
        if !files.is_empty() {
            packs.push(Pack {
                id: item.id.clone(),
                label: item.label.clone(),
                graphics_files: files,
            });
        }
    }
    Ok(packs)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Picker {
    Maps,
    Graphics,
}

impl Picker {
    fn installed_ids(self, root: &std::path::Path, packs: &[Pack]) -> Vec<String> {
        // An unreadable or ambiguous directory disqualifies that pack alone.
        packs
            .iter()
            .filter(|pack| {
                let available = match self {
                    Self::Maps => play::installed_map_pack(root, &pack.id),
                    Self::Graphics => {
                        play::installed_graphics_pack(root, &pack.id, &pack.graphics_files)
                    }
                };
                matches!(available, Ok(true))
            })
            .map(|pack| pack.id.clone())
            .collect()
    }
}

fn label<'a>(packs: &'a [Pack], id: &'a str) -> &'a str {
    packs
        .iter()
        .find(|pack| pack.id == id)
        .map_or(id, |pack| &pack.label)
}

impl Session {
    pub(crate) fn set_pack_options(&mut self, catalog: Option<&Catalog>) {
        self.installed_maps = None;
        self.installed_graphics = None;
        self.map_options = catalog.and_then(|c| options(c).ok()).unwrap_or_default();
        self.graphics_options = catalog
            .and_then(|c| graphics_options(c).ok())
            .unwrap_or_default();
    }

    pub(super) fn check_map_selection(&self) -> Result<()> {
        play::validate_map_pack_ids(&self.map_packs)?;
        ensure!(
            self.map_packs
                .iter()
                .all(|id| self.map_options.iter().any(|p| &p.id == id)),
            "A selected map pack is unavailable. Refresh the file list or clear that pack."
        );
        Ok(())
    }

    pub(super) fn check_graphics_selection(&self) -> Result<()> {
        play::validate_graphics_pack_ids(&self.graphics_packs)?;
        for id in &self.graphics_packs {
            let pack = self.graphics_options.iter().find(|p| &p.id == id)
                .ok_or_else(|| anyhow::anyhow!("A selected graphics pack is unavailable. Refresh the file list or clear that pack."))?;
            ensure!(
                play::installed_graphics_pack(&self.root, id, &pack.graphics_files)?,
                "Install or repair {} in Files & packs, or remove it from your graphics selection.",
                pack.label
            );
        }
        Ok(())
    }

    pub(super) fn packs_ui(&mut self, ui: &mut Ui) {
        for picker in [Picker::Maps, Picker::Graphics] {
            let (title, default, options, selected) = match picker {
                Picker::Maps => (
                    "Map packs",
                    "Standard maps",
                    &self.map_options,
                    &self.map_packs,
                ),
                Picker::Graphics => (
                    "Graphics packs",
                    "Standard graphics",
                    &self.graphics_options,
                    &self.graphics_packs,
                ),
            };
            if options.is_empty() && selected.is_empty() {
                continue;
            }
            let summary = if selected.is_empty() {
                default.to_owned()
            } else {
                selected
                    .iter()
                    .map(|id| label(options, id))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let short = if summary.chars().count() <= 32 {
                summary.clone()
            } else if selected.len() == 1 {
                "1 pack selected".into()
            } else {
                format!("{} packs selected", selected.len())
            };
            field(ui, title, |ui| {
                let response = egui::CollapsingHeader::new(short)
                    .id_salt(("ma packs", title, &self.root))
                    .show(ui, |ui| self.pack_order(ui, picker));
                response.header_response.on_hover_text(summary);
                if response.body_returned.is_none() {
                    match picker {
                        Picker::Maps => self.installed_maps = None,
                        Picker::Graphics => self.installed_graphics = None,
                    }
                }
            });
        }
    }

    fn pack_order(&mut self, ui: &mut Ui, picker: Picker) {
        let (options, selected, cache, kind) = match picker {
            Picker::Maps => (
                &self.map_options,
                &mut self.map_packs,
                &mut self.installed_maps,
                "Map",
            ),
            Picker::Graphics => (
                &self.graphics_options,
                &mut self.graphics_packs,
                &mut self.installed_graphics,
                "Graphics",
            ),
        };
        // Probe once per expansion and independently recheck on launch.
        let installed = cache.get_or_insert_with(|| picker.installed_ids(&self.root, options));
        ui.spacing_mut().item_spacing.y = 4.;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let mut next = selected.clone();
        let show_unavailable = |ui: &mut Ui| {
            ui.colored_label(GOLD, "Unavailable")
                .on_hover_text("Install or repair this pack in Files & packs.");
        };
        ui.horizontal_wrapped(|ui| {
            for (index, id) in selected.iter().enumerate() {
                if selected.len() > 2 && index > 0 {
                    ui.end_row();
                }
                let mut checked = true;
                if ui
                    .checkbox(
                        &mut checked,
                        format!("{}. {}", index + 1, label(options, id)),
                    )
                    .changed()
                {
                    next.retain(|item| item != id);
                }
                if !installed.contains(id) {
                    show_unavailable(ui);
                }
                if index > 0 {
                    let action = if selected.len() == 2 {
                        "Swap order"
                    } else {
                        "Move up"
                    };
                    if ui.button(action).clicked() && next == *selected {
                        next.swap(index - 1, index);
                    }
                }
            }
            if picker == Picker::Graphics
                && selected.len() > 1
                && selected.iter().all(|id| installed.contains(id))
            {
                ui.colored_label(MUTED, "Last pack wins");
            }
            for pack in options {
                if selected.contains(&pack.id) {
                    continue;
                }
                let mut checked = false;
                let available = installed.contains(&pack.id);
                if ui
                    .add_enabled(available, egui::Checkbox::new(&mut checked, &pack.label))
                    .changed()
                {
                    next.push(pack.id.clone());
                }
                if !available {
                    show_unavailable(ui);
                }
            }
        });
        if next != *selected {
            *selected = next;
            if let Some(path) = &self.client_file {
                let saved = match picker {
                    Picker::Maps => play::choice::save_maps(path, &self.root, selected),
                    Picker::Graphics => play::choice::save_graphics(path, &self.root, selected),
                };
                if let Err(error) = saved {
                    self.message = Some(format!(
                        "{kind} order saved for this session only. {error:#}"
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eq_install::play::choice::{self, Choice};

    fn click(session: &mut Session, ctx: &egui::Context, label: &str) {
        click_pack(session, ctx, label, Picker::Maps)
    }
    fn click_pack(session: &mut Session, ctx: &egui::Context, label: &str, picker: Picker) {
        let mut out = ctx.run_ui(Default::default(), |ui| session.pack_order(ui, picker));
        out.textures_delta.clear();
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        let mut events = vec![egui::Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }));
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| session.pack_order(ui, picker),
        )
        .textures_delta
        .clear();
    }

    #[test]
    fn a_broken_map_directory_does_not_disable_other_packs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let directory = root.join("maps/packs");
        std::fs::create_dir_all(directory.join("Good"))?;
        std::fs::write(directory.join("Good/arena.txt"), b"map")?;
        std::fs::write(directory.join("Broken"), b"not a directory")?;
        assert!(play::installed_map_pack(root, "Broken").is_err());
        let mut session = Session {
            map_options: ["Broken", "Good"]
                .map(|id| Pack {
                    id: id.into(),
                    label: id.into(),
                    graphics_files: vec![],
                })
                .into_iter()
                .collect(),
            ..Session::default()
        };
        let installed = Picker::Maps.installed_ids(root, &session.map_options);
        assert_eq!(installed, ["Good"]);
        session.resume(root);
        let ctx = egui::Context::default();
        crate::theme(&ctx);
        click(&mut session, &ctx, "Broken");
        assert!(session.map_packs.is_empty());
        click(&mut session, &ctx, "Good");
        assert_eq!(session.map_packs, ["Good"]);
        Ok(())
    }

    #[test]
    fn load_order_uses_named_folders_independently_of_download_choices() -> Result<()> {
        let mut catalog = Catalog::demo()?;
        assert!(options(&catalog)?.is_empty()); // conventional maps have no pack ID
        catalog.bytes = String::from_utf8(catalog.bytes)?
            .replace("maps/demo.txt", "maps/packs/Atlas/demo.txt")
            .replace("maps/demo_1.txt", "maps/packs/Beacon/demo_1.txt")
            .into_bytes();
        assert!(catalog.extras.is_empty());
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("prefs/clients.json");
        let root = temp.path().join("Game");
        std::fs::create_dir(&root)?;
        choice::save(&file, &root, &Choice::Managed)?;
        let mut session = Session::default();
        session.set_pack_options(Some(&catalog));
        session.resume(&root);
        session.client_file = Some(file.clone());
        session.managed_client = true;
        session.installed_maps = Some(vec!["Beacon".into()]);
        let ctx = egui::Context::default();
        crate::theme(&ctx);
        click(&mut session, &ctx, "Brewall's (demo)");
        assert!(session.map_packs.is_empty(), "missing pack was selectable");
        click(&mut session, &ctx, "Good's (demo)");
        session.installed_maps = Some(vec!["Atlas".into(), "Beacon".into()]);
        click(&mut session, &ctx, "Brewall's (demo)");
        assert_eq!(session.map_packs, ["Beacon", "Atlas"]);
        assert_eq!(
            choice::load_with_packs(&file, &root)?.unwrap().1.maps,
            session.map_packs
        );
        click(&mut session, &ctx, "Swap order");
        assert_eq!(session.map_packs, ["Atlas", "Beacon"]);
        assert_eq!(
            choice::load_with_packs(&file, &root)?.unwrap().1.maps,
            session.map_packs
        );
        session.set_pack_options(None);
        assert!(session.check_map_selection().is_err());
        click(&mut session, &ctx, "1. Atlas");
        click(&mut session, &ctx, "1. Beacon");
        assert!(
            choice::load_with_packs(&file, &root)?
                .unwrap()
                .1
                .maps
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn long_unavailable_map_names_do_not_push_launch_off_screen() {
        let mut app = crate::Launcher::new().unwrap();
        app.session.resume(std::path::Path::new("Game"));
        app.session.select_client("local".into());
        app.session.downloads.ma = true;
        app.session.map_packs = (0..6)
            .map(|n| format!("map-{n}-{}", "w".repeat(90)))
            .collect();
        let ctx = egui::Context::default();
        crate::theme(&ctx);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    crate::DEFAULT_SIZE,
                )),
                ..Default::default()
            },
            |ui| app.draw(ui),
        );
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(
            |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()=="6 packs selected")
        ));
        crate::tests::assert_button_visible(&out, crate::DEFAULT_SIZE, "Launch EQ");
    }

    #[test]
    fn map_selection_works_for_local_ma_clients_but_is_hidden_for_titanium() -> Result<()> {
        let mut session = Session::default();
        session.downloads.ma = true;
        let temp = tempfile::tempdir()?;
        let pack = temp.path().join("maps/packs/Atlas");
        std::fs::create_dir_all(&pack)?;
        std::fs::write(pack.join("arena.txt"), b"map")?;
        session.resume(temp.path());
        session.map_options.push(Pack {
            id: "Atlas".into(),
            label: "Atlas".into(),
            graphics_files: vec![],
        });
        let ctx = egui::Context::default();
        crate::theme(&ctx);
        let shows_maps = |session: &mut Session| {
            let mut out = ctx.run_ui(Default::default(), |ui| session.client_ui(ui));
            out.textures_delta.clear();
            out.shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Map packs"))
        };
        assert!(!shows_maps(&mut session));
        session.select_client("local".into());
        assert!(shows_maps(&mut session));
        assert!(!session.managed_client);
        click(&mut session, &ctx, "Atlas");
        assert_eq!(session.map_packs, ["Atlas"]);
        session.check_map_selection()?;
        click(&mut session, &ctx, "1. Atlas");
        assert!(session.map_packs.is_empty());
        Ok(())
    }

    #[test]
    fn graphics_order_tracks_complete_native_packs_and_survives_titanium() -> Result<()> {
        let mut catalog = Catalog::load(
            include_bytes!("../../../../fixtures/graphics-demo.json").to_vec(),
            "demo".into(),
        )?;
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Game");
        std::fs::create_dir(&root)?;
        let prefs = temp.path().join("prefs/clients.json");
        let mut session = Session::default();
        session.set_pack_options(Some(&catalog));
        session.resume(&root);
        session.client_file = Some(prefs.clone());
        session.select_client("MA Client".into());
        session.remember(Choice::Managed);
        session.downloads.ma = true;
        let ctx = egui::Context::default();
        crate::theme(&ctx);
        assert_eq!(session.graphics_options.len(), 2);
        let click = |s: &mut Session, name| click_pack(s, &ctx, name, Picker::Graphics);
        click(&mut session, "Highres 4X HD (demo)");
        assert!(session.graphics_packs.is_empty());
        for pack in &session.graphics_options {
            for file in &pack.graphics_files {
                let path = root.join(&file.path);
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(path, vec![0; file.size as usize])?;
            }
        }
        session.resume(&root);
        click(&mut session, "Highres 4X HD (demo)");
        click(&mut session, "EQ Classic HD (demo)");
        assert!(catalog.extras.is_empty());
        assert_eq!(session.graphics_packs, ["dark", "bright"]);
        click(&mut session, "Swap order");
        assert_eq!(session.graphics_packs, ["bright", "dark"]);
        assert!(session.map_packs.is_empty());
        session.check_graphics_selection()?;
        assert_eq!(
            choice::load_with_packs(&prefs, &root)?.unwrap().1.graphics,
            session.graphics_packs
        );
        let shows_picker = |s: &mut Session| {
            let mut out = ctx.run_ui(Default::default(), |ui| s.client_ui(ui));
            out.textures_delta.clear();
            out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()=="Graphics packs"),
            )
        };
        assert!(shows_picker(&mut session));
        session.native = None;
        session.remember(Choice::Original);
        assert!(!shows_picker(&mut session));
        catalog.switch_profile("legacy".into())?;
        assert!(graphics_options(&catalog)?.is_empty());
        session.select_client("MA Client".into());
        session.remember(Choice::Managed);
        assert_eq!(session.graphics_packs, ["bright", "dark"]);
        std::fs::remove_file(root.join("graphics/packs/bright/forest.s3d/tree.bmp"))?;
        assert!(session.check_graphics_selection().is_err());
        click(&mut session, "1. EQ Classic HD (demo)");
        session.check_graphics_selection()?;
        assert_eq!(session.graphics_packs, ["dark"]);
        session.set_pack_options(None);
        assert!(session.check_graphics_selection().is_err());
        click(&mut session, "1. dark");
        session.check_graphics_selection()?;
        assert!(session.graphics_packs.is_empty());
        Ok(())
    }
}
