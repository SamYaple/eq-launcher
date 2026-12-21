//! Restore the executable choice and pack orders. Checking a local file or current
//! managed release can take time, so keep it off the UI thread.
use super::{Choice, Session};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use eq_install::{Control, ma_update, play::choice};
use std::{path::PathBuf, sync::atomic::AtomicBool, thread, time::Duration};

pub(super) type Load = thread::JoinHandle<Result<(Choice, Option<PathBuf>, choice::PackOrders)>>;

impl Session {
    pub(crate) fn restore_client(&mut self, file: PathBuf) {
        if self.client_file.as_ref() == Some(&file) {
            return;
        }
        self.client_file = Some(file.clone());
        if matches!(file.try_exists(), Ok(false)) {
            return;
        }
        let root = self.root.clone();
        let task = thread::Builder::new()
            .name("eq-client-preference".into())
            .spawn(move || {
                let (selected, packs) = choice::load_with_packs(&file, &root)?
                    .unwrap_or((Choice::Original, choice::PackOrders::default()));
                let path = match &selected {
                    Choice::Original => None,
                    Choice::Manual(path) => Some(path.clone()),
                    Choice::Managed => Some(
                        ma_update::current(&Control {
                            cancel: &AtomicBool::new(false),
                            progress: &|_, _| {},
                        })?
                        .context("Managed MA Client unavailable")?
                        .1,
                    ),
                };
                Ok((selected, path, packs))
            });
        match task {
            Ok(task) => self.restoring = Some(task),
            Err(e) => self.message = Some(format!("Could not check the saved game client. {e}")),
        }
    }

    pub(super) fn loading_choice(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(task) = self.restoring.as_ref() else {
            return false;
        };
        if !task.is_finished() {
            ui.label("Verifying the saved game client");
            ui.ctx().request_repaint_after(Duration::from_millis(50));
            return true;
        }
        let result = self
            .restoring
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Verification stopped")));
        match result {
            Ok((choice, path, packs)) => {
                self.map_packs = packs.maps;
                self.graphics_packs = packs.graphics;
                self.managed_client = choice == Choice::Managed;
                self.manual_saved = matches!(choice, Choice::Manual(_));
                self.native = path;
                if self.manual_saved {
                    self.automatic = None;
                }
            }
            Err(e) => {
                self.message = Some(format!(
                    "Could not restore the saved client. Select a game client again. {e:#}"
                ))
            }
        }
        false
    }

    pub(super) fn remember(&mut self, selected: Choice) {
        self.managed_client = selected == Choice::Managed;
        self.manual_saved = false;
        let Some(file) = &self.client_file else {
            return;
        };
        match choice::save_and_restore_packs(file, &self.root, &selected) {
            Ok(packs) => {
                self.map_packs = packs.maps;
                self.graphics_packs = packs.graphics;
                self.manual_saved = matches!(selected, Choice::Manual(_));
            }
            Err(e) => self.message = Some(format!("Client selected for this session only. {e:#}")),
        }
    }

    pub(super) fn check_remembered_client(&self) -> Result<()> {
        ensure!(
            self.restoring.is_none(),
            "Wait for client verification to finish"
        );
        if self.manual_saved {
            let file = self
                .client_file
                .as_deref()
                .context("Missing client preferences")?;
            let path = self.native.as_ref().context("Choose a game client again")?;
            ensure!(
                choice::load(file, &self.root)? == Some(Choice::Manual(path.canonicalize()?)),
                "Saved client changed. Select the executable again."
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reinstall_after_failed_client_restore_recovers_map_order_immediately() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Game");
        std::fs::create_dir(&root)?;
        let prefs = temp.path().join("prefs/clients.json");
        choice::save(&prefs, &root, &Choice::Managed)?;
        let order = vec!["zulu".to_owned(), "alpha".to_owned()];
        choice::save_maps(&prefs, &root, &order)?;
        choice::save_graphics(&prefs, &root, &["classic".into()])?;

        // The missing managed executable prevented restoring the choice.
        let mut session = Session::default();
        session.resume(&root);
        session.client_file = Some(prefs);
        assert!(session.map_packs.is_empty());
        session.select_client(root.join("eq-client"));
        session.remember(Choice::Managed);
        assert_eq!(session.map_packs, order);
        assert_eq!(session.graphics_packs, ["classic"]);
        assert!(!session.active());
        Ok(())
    }

    #[test]
    fn restart_restores_the_selected_executable_and_map_order() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let game = temp.path().join("EQ installation");
        std::fs::create_dir(&game)?;
        let file = temp.path().join("prefs/clients.json");
        let exe = temp
            .path()
            .join(format!("eq-client{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&exe, b"test client")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700))?;
        }
        let mut app = Session::default();
        app.resume(&game);
        app.restore_client(file.clone());
        app.select_client(exe.clone());
        app.remember(Choice::Manual(exe.clone()));
        assert!(app.manual_saved, "{:?}", app.message);
        app.check_remembered_client()?;
        let order = vec!["zulu".to_owned(), "alpha".to_owned()];
        choice::save_maps(&file, &game, &order)?;
        choice::save_graphics(&file, &game, &["highres".into(), "classic".into()])?;
        let mut next = Session::default();
        next.resume(&game);
        next.restore_client(file);
        let ctx = egui::Context::default();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while next.restoring.is_some() {
            assert!(std::time::Instant::now() < end);
            ctx.run_ui(Default::default(), |ui| {
                next.loading_choice(ui);
            })
            .textures_delta
            .clear();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(same_path(&exe, next.native.as_ref().unwrap()));
        assert_eq!(next.map_packs, order);
        assert_eq!(next.graphics_packs, ["highres", "classic"]);
        assert!(!next.active() && !next.use_sso && !next.offline);
        next.check_remembered_client()?;
        std::fs::write(&exe, b"changed")?;
        assert!(next.check_remembered_client().is_err());
        Ok(())
    }
    fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
        a.canonicalize().unwrap() == b.canonicalize().unwrap()
    }
}
