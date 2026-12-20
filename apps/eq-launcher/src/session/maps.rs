//! Map installation is independent of the ordered list used at launch.
use super::{Session, play};
use crate::{
    Catalog,
    view::{GOLD, MUTED, field},
};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{Kind, ma_update, manifest};
use std::{sync::atomic::AtomicBool, thread, time::Duration};

#[derive(Clone)]
pub(super) struct Pack {
    id: String,
    label: String,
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
                });
            }
        }
    }
    Ok(packs)
}

// A missing, unreadable or ambiguous directory disqualifies that pack alone.
// Launch checks each selected directory again and reports the exact failure.
fn installed_ids(root: &std::path::Path, packs: &[Pack]) -> Vec<String> {
    packs
        .iter()
        .filter(|pack| matches!(play::installed_map_pack(root, &pack.id), Ok(true)))
        .map(|pack| pack.id.clone())
        .collect()
}

pub(super) enum Check {
    Checking(thread::JoinHandle<Result<Vec<String>>>),
    Ready(Result<Vec<String>>),
}

impl Session {
    pub(crate) fn set_map_options(&mut self, catalog: Option<&Catalog>) {
        self.map_check = None;
        self.map_options = catalog.and_then(|c| options(c).ok()).unwrap_or_default();
    }

    pub(super) fn check_map_selection(&self) -> Result<()> {
        play::validate_map_pack_ids(&self.map_packs)?;
        if !self.map_packs.is_empty() {
            ensure!(
                self.managed_client,
                "Update to a verified MA Client or clear the selected map packs."
            );
            ensure!(
                self.map_packs
                    .iter()
                    .all(|id| self.map_options.iter().any(|p| &p.id == id)),
                "A selected map pack is unavailable. Refresh the file list or clear that pack."
            );
        }
        Ok(())
    }

    fn check_installed_maps(&self) -> Result<Check> {
        ensure!(
            self.managed_client,
            "Select a verified MA Client to use map packs."
        );
        let root = self.root.clone();
        let client = self.native.clone().context("Select MA Client first.")?;
        let packs = self.map_options.clone();
        let unsupported = if self.map_packs.is_empty() {
            "This MA Client version doesn’t support map packs."
        } else {
            "Update MA Client to use map packs or clear the selection."
        };
        let job = thread::Builder::new()
            .name("eq-map-packs".into())
            .spawn(move || {
                let current = ma_update::current(&eq_install::Control {
                    cancel: &AtomicBool::new(false),
                    progress: &|_, _| {},
                })?;
                ensure!(
                    current.is_some_and(|(asset, path)| asset.map_packs && path == client),
                    unsupported
                );
                Ok(installed_ids(&root, &packs))
            })?;
        Ok(Check::Checking(job))
    }

    fn map_label<'a>(&'a self, id: &'a str) -> &'a str {
        self.map_options
            .iter()
            .find(|pack| pack.id == id)
            .map_or(id, |pack| &pack.label)
    }

    pub(super) fn map_ui(&mut self, ui: &mut Ui) {
        if self.map_options.is_empty() && self.map_packs.is_empty() {
            return;
        }
        let summary = if self.map_packs.is_empty() {
            "Standard maps".to_owned()
        } else {
            self.map_packs
                .iter()
                .map(|id| self.map_label(id))
                .collect::<Vec<_>>()
                .join(", ")
        };
        field(ui, "Map packs", |ui| {
            let short = if summary.chars().count() <= 32 {
                summary.clone()
            } else if self.map_packs.len() == 1 {
                "1 pack selected".into()
            } else {
                format!("{} packs selected", self.map_packs.len())
            };
            let response = egui::CollapsingHeader::new(short)
                .id_salt(("ma maps", &self.root))
                .show(ui, |ui| self.map_order(ui));
            response.header_response.on_hover_text(summary);
            if response.body_returned.is_none() {
                self.map_check = None;
            }
        });
    }

    fn map_order(&mut self, ui: &mut Ui) {
        if self.map_check.is_none() {
            self.map_check = Some(
                self.check_installed_maps()
                    .unwrap_or_else(|e| Check::Ready(Err(e))),
            );
        }
        if matches!(&self.map_check, Some(Check::Checking(job)) if job.is_finished())
            && let Some(Check::Checking(job)) = self.map_check.take()
        {
            self.map_check =
                Some(Check::Ready(job.join().unwrap_or_else(|_| {
                    Err(anyhow::anyhow!("Could not check installed maps."))
                })));
        }
        ui.spacing_mut().item_spacing.y = 4.;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let installed = match &self.map_check {
            Some(Check::Ready(Ok(ids))) => {
                if ids.len() < self.map_options.len() {
                    ui.colored_label(MUTED, "Install or repair missing maps in Files & packs.");
                }
                ids.as_slice()
            }
            Some(Check::Ready(Err(error))) => {
                ui.colored_label(GOLD, error.to_string());
                &[][..]
            }
            _ => {
                ui.label("Checking installed maps");
                ui.ctx().request_repaint_after(Duration::from_millis(50));
                return;
            }
        };
        let mut next = self.map_packs.clone();
        for (index, id) in self.map_packs.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                let mut checked = true;
                if ui
                    .checkbox(
                        &mut checked,
                        format!("{}. {}", index + 1, self.map_label(id)),
                    )
                    .changed()
                {
                    next.retain(|item| item != id);
                }
                if index > 0 && ui.button("Move up").clicked() && next == self.map_packs {
                    next.swap(index - 1, index);
                }
                if !installed.contains(id) {
                    ui.colored_label(GOLD, "Unavailable");
                }
            });
        }
        for pack in &self.map_options {
            if self.map_packs.contains(&pack.id) {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                let mut checked = false;
                let available = installed.contains(&pack.id);
                if ui
                    .add_enabled(available, egui::Checkbox::new(&mut checked, &pack.label))
                    .changed()
                {
                    next.push(pack.id.clone());
                }
                if !available && matches!(self.map_check, Some(Check::Ready(Ok(_)))) {
                    ui.colored_label(GOLD, "Unavailable");
                }
            });
        }
        if next != self.map_packs {
            self.map_packs = next;
            if let Some(path) = &self.client_file
                && let Err(error) = play::choice::save_maps(path, &self.root, &self.map_packs)
            {
                self.message = Some(format!("Map order saved for this session only. {error:#}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eq_install::play::choice::{self, Choice};

    fn click(session: &mut Session, ctx: &egui::Context, label: &str) {
        let mut out = ctx.run_ui(Default::default(), |ui| session.map_order(ui));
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
            |ui| session.map_order(ui),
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
                })
                .to_vec(),
            ..Session::default()
        };
        let installed = installed_ids(root, &session.map_options);
        assert_eq!(installed, ["Good"]);
        session.map_check = Some(Check::Ready(Ok(installed)));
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
        session.set_map_options(Some(&catalog));
        session.resume(&root);
        session.client_file = Some(file.clone());
        session.managed_client = true;
        session.map_check = Some(Check::Ready(Ok(vec!["Beacon".into()])));
        let ctx = egui::Context::default();
        crate::theme(&ctx);
        click(&mut session, &ctx, "Brewall's (demo)");
        assert!(session.map_packs.is_empty(), "missing pack was selectable");
        click(&mut session, &ctx, "Good's (demo)");
        session.map_check = Some(Check::Ready(Ok(vec!["Atlas".into(), "Beacon".into()])));
        click(&mut session, &ctx, "Brewall's (demo)");
        assert_eq!(session.map_packs, ["Beacon", "Atlas"]);
        assert_eq!(
            choice::load_with_maps(&file, &root)?.unwrap().1,
            session.map_packs
        );
        click(&mut session, &ctx, "Move up");
        assert_eq!(session.map_packs, ["Atlas", "Beacon"]);
        assert_eq!(
            choice::load_with_maps(&file, &root)?.unwrap().1,
            session.map_packs
        );
        session.set_map_options(None);
        assert!(session.check_map_selection().is_err());
        session.map_check = Some(Check::Ready(Err(anyhow::anyhow!("Unsupported client"))));
        click(&mut session, &ctx, "1. Atlas");
        click(&mut session, &ctx, "1. Beacon");
        assert!(choice::load_with_maps(&file, &root)?.unwrap().1.is_empty());
        Ok(())
    }

    #[test]
    fn long_unavailable_map_names_do_not_push_launch_off_screen() {
        let mut app = crate::Launcher::new().unwrap();
        app.session.resume(std::path::Path::new("Game"));
        app.session.select_client("local".into());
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
    fn map_selection_is_native_only_and_can_be_cleared_on_local_clients() {
        let mut session = Session::default();
        session.map_packs.push("Atlas".to_owned());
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
        assert!(session.check_map_selection().is_err());
        click(&mut session, &ctx, "1. Atlas");
        assert!(session.check_map_selection().is_ok());
    }
}
