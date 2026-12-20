//! Optional portable proxy installation. Choosing or installing a package
//! does not start a process or change any login settings.
use crate::view::{
    GOLD, MUTED, card, choice, confirmation, field, folder, form_card, primary, storage,
};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{Control, proxy_install, transfers};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, TryRecvError},
    },
    time::Duration,
};

mod maintenance;
use maintenance::Maintenance;
use proxy_install::{FOLDER, VERSION};

fn outside_game(parent: &Path, game_root: &Path) -> Result<()> {
    let game = game_root
        .canonicalize()
        .context("Check the selected EQ folder")?;
    let folder = parent
        .canonicalize()
        .context("Check the proxy parent folder")?;
    ensure!(game.is_dir(), "Choose an existing EQ folder");
    let mut nested = folder.starts_with(&game);
    #[cfg(windows)]
    {
        nested |= folder
            .ancestors()
            .any(|ancestor| ancestor.as_os_str().eq_ignore_ascii_case(game.as_os_str()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let root = game.metadata()?;
        for ancestor in folder.ancestors() {
            let dir = ancestor.metadata()?;
            nested |= (root.dev(), root.ino()) == (dir.dev(), dir.ino());
        }
    }
    ensure!(
        !nested,
        "Choose a parent folder outside the EQ installation"
    );
    Ok(())
}

struct Review {
    plan: proxy_install::Plan,
    local: Option<PathBuf>,
    limit: u32,
}

impl Review {
    fn confirm(&self, ctx: &egui::Context) -> Option<bool> {
        let action = if self.local.is_some() {
            "Install local package"
        } else {
            "Download and install"
        };
        confirmation(ctx, action, |ui| {
            ui.heading(format!("Install P99 Login Proxy v{VERSION}?"));
            ui.label("Setup verifies SHA-256 before installing. It won't start the proxy.");
            egui::ScrollArea::vertical()
                .max_height(235.)
                .show(ui, |ui| {
                    ui.strong(self.plan.package_name());
                    if let Some(local) = &self.local {
                        ui.label(local.display().to_string());
                    } else {
                        ui.label("Download from GitHub · eq-p99-tools/p99-login-proxy");
                        if self.limit == 0 {
                            ui.label("No download limit");
                        } else {
                            ui.label(format!("Download limit · {} MB/s", self.limit));
                        }
                    }
                    ui.strong("New folder");
                    ui.label(self.plan.destination().display().to_string());
                    storage(ui, self.plan.budgets(), None);
                });
        })
    }
}

pub(super) struct Job {
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicUsize>,
    result: mpsc::Receiver<Result<PathBuf>>,
}

impl Job {
    fn start(review: Review, game_root: PathBuf) -> Result<Self> {
        Self::spawn(move |control| {
            let parent = review
                .plan
                .destination()
                .parent()
                .context("Missing parent folder")?;
            outside_game(parent, &game_root)?;
            proxy_install::install(&review.plan, review.limit, control)
        })
    }

    pub(super) fn managed(game_root: PathBuf) -> Result<Self> {
        Self::spawn(move |control| {
            let parent = eq_install::config_dir()?;
            outside_game(&parent, &game_root)?;
            let destination = parent.join(FOLDER);
            if let Some(exe) = proxy_install::existing(&destination, control)
                .context("Could not verify the existing proxy. Your files were preserved.")?
            {
                return Ok(exe);
            }
            let setup = Setup {
                parent: Some(parent),
                ..Default::default()
            };
            let review = setup.preview(&game_root, eq_install::transfer_settings_path)?;
            proxy_install::install(&review.plan, review.limit, control)
        })
    }

    fn spawn(run: impl FnOnce(&Control<'_>) -> Result<PathBuf> + Send + 'static) -> Result<Self> {
        let (send, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let percent = Arc::new(AtomicUsize::new(0));
        let progress = percent.clone();
        std::thread::Builder::new().spawn(move || {
            let _ = send.send(run(&Control {
                cancel: &stop,
                progress: &|done, total| {
                    progress.store(done.saturating_mul(100) / total.max(1), Ordering::Relaxed);
                },
            }));
        })?;
        Ok(Self {
            cancel,
            percent,
            result,
        })
    }

    pub(super) fn poll(&self) -> Option<Result<PathBuf>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("Proxy installer stopped unexpectedly")))
            }
        }
    }

    pub(super) fn draw(&self, ui: &mut Ui) {
        ui.label("Verifying and installing P99 Login Proxy…");
        let fraction = self.percent.load(Ordering::Relaxed) as f32 / 100.;
        ui.add(egui::ProgressBar::new(fraction).show_percentage());
        if self.cancel.load(Ordering::Relaxed) {
            ui.label("Cancelling…");
        } else if ui.button("Cancel installation").clicked() {
            self.cancel.store(true, Ordering::Relaxed);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Setup {
    parent: Option<PathBuf>,
    local: Option<PathBuf>,
    review: Option<Review>,
    job: Option<Job>,
    error: Option<String>,
    maintenance: Option<Maintenance>,
}

impl Setup {
    pub fn busy(&self) -> bool {
        self.review.is_some()
            || self.job.is_some()
            || self.maintenance.as_ref().is_some_and(Maintenance::busy)
    }

    fn preview(
        &self,
        game_root: &Path,
        preferences: impl FnOnce() -> Result<PathBuf>,
    ) -> Result<Review> {
        let parent = self.parent.as_deref().context("Choose a parent folder")?;
        outside_game(parent, game_root)?;
        let limit = if self.local.is_some() {
            0
        } else {
            preferences().and_then(|path| transfers::load(&path))
                .context("Cannot read the saved download limit. Check transfer settings or use a local package.")?
                .max_download_mb_per_sec
        };
        let plan = proxy_install::preview(&parent.join(FOLDER), self.local.as_deref())?;
        ensure!(
            !plan.budgets().is_empty(),
            "Could not check available space"
        );
        Ok(Review {
            plan,
            local: self.local.clone(),
            limit,
        })
    }

    fn choices(&mut self, ui: &mut Ui, game_root: &Path) {
        field(ui, "Version", |ui| {
            ui.label(
                egui::RichText::new(format!("Install P99 Login Proxy · v{VERSION}"))
                    .size(18.)
                    .strong(),
            )
        });
        field(ui, "Source", |ui| {
            ui.horizontal_wrapped(|ui| {
                if choice(ui, self.local.is_none(), "GitHub release").clicked() {
                    self.local = None;
                    self.error = None;
                }
                let (label, ext) = if cfg!(windows) {
                    ("Local ZIP", "zip")
                } else {
                    ("Local AppImage", "AppImage")
                };
                if choice(ui, self.local.is_some(), label).clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter(format!("P99 Login Proxy v{VERSION}"), &[ext])
                        .pick_file()
                {
                    self.local = Some(path);
                    self.error = None;
                }
            });
            if let Some(local) = &self.local {
                let path = local.display().to_string();
                ui.add(egui::Label::new(&path).truncate())
                    .on_hover_text(path);
            }
        });
        if folder(ui, "Parent folder", &mut self.parent) {
            self.error = None;
        }
        field(ui, "New folder", |ui| {
            let path = self.parent.as_ref().map_or_else(
                || FOLDER.to_owned(),
                |parent| parent.join(FOLDER).display().to_string(),
            );
            ui.add(egui::Label::new(&path).truncate())
                .on_hover_text(path);
            ui.colored_label(
                MUTED,
                "Choose a location outside EQ. Setup won’t start the proxy.",
            );
        });
        if field(ui, "", |ui| {
            primary(ui, "Review proxy installation", self.parent.is_some())
        }) {
            self.error = None;
            match self.preview(game_root, eq_install::transfer_settings_path) {
                Ok(review) => self.review = Some(review),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, game_root: &Path) -> Option<PathBuf> {
        if self.busy() && ui.ctx().input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if let Some(m) = &mut self.maintenance {
                m.cancel();
            }
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        if let Some(job) = &self.job {
            let Some(result) = job.poll() else {
                card(ui, |ui| job.draw(ui));
                return None;
            };
            self.job = None;
            match result {
                Ok(executable) => return Some(executable),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        form_card(ui, |ui| {
            ui.add_enabled_ui(!self.busy(), |ui| {
                field(ui, "Proxy", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if choice(ui, self.maintenance.is_none(), "Install a copy").clicked() {
                            self.maintenance = None;
                            self.error = None;
                        }
                        if choice(ui, self.maintenance.is_some(), "Update or roll back").clicked()
                            && self.maintenance.is_none()
                        {
                            self.maintenance = Some(Maintenance::default());
                            self.error = None;
                        }
                    });
                });
            });
            if let Some(m) = &mut self.maintenance {
                m.draw(ui, game_root);
                return;
            }
            ui.add_enabled_ui(self.review.is_none(), |ui| self.choices(ui, game_root));
            if let Some(error) = &self.error {
                field(ui, "", |ui| ui.colored_label(GOLD, error));
            }
        });
        let approved = self.review.as_ref()?.confirm(ui.ctx())?;
        let review = self.review.take()?;
        if approved {
            match Job::start(review, game_root.to_owned()) {
                Ok(job) => self.job = Some(job),
                Err(error) => self.error = Some(format!("Cannot start proxy installer. {error:#}")),
            }
            ui.ctx().request_repaint();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Key::{self, Enter, Escape, Tab};
    use std::{fs, time::Instant};

    fn frame(
        ctx: &egui::Context,
        setup: &mut Setup,
        game: &Path,
        key: Option<Key>,
    ) -> Option<PathBuf> {
        let mut input = egui::RawInput::default();
        if let Some(key) = key {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let mut installed = None;
        let mut output = ctx.run_ui(input, |ui| {
            if let Some(path) = setup.draw(ui, game) {
                assert!(installed.replace(path).is_none());
            }
        });
        output.textures_delta.clear();
        installed
    }

    #[test]
    fn reject_game_tree_and_unreadable_limits_before_downloading() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let game = temp.path().join("game");
        let nested = game.join("subfolder");
        fs::create_dir_all(&nested)?;
        let prefs = temp.path().join("prefs.json");
        let mut setup = Setup::default();
        for path in [&game, &nested] {
            setup.parent = Some(path.clone());
            assert!(setup.preview(&game, || Ok(prefs.clone())).is_err());
        }
        setup.parent = Some(temp.path().to_owned());
        fs::write(&prefs, b"bad json")?;
        assert!(setup.preview(&game, || Ok(prefs.clone())).is_err());
        fs::remove_file(&prefs)?;
        transfers::save(
            &prefs,
            transfers::Settings {
                max_download_mb_per_sec: 5,
                ..Default::default()
            },
        )?;
        let review = setup.preview(&game, || Ok(prefs))?;
        assert_eq!(review.limit, 5);
        let destination = review.plan.destination().to_owned();
        setup.review = Some(review);
        let ctx = egui::Context::default();
        for key in [None, None, Some(Escape)] {
            assert_eq!(frame(&ctx, &mut setup, &game, key), None);
        }
        assert!(!setup.busy());
        assert!(!destination.exists());
        Ok(())
    }

    #[test]
    fn local_release_requires_confirmation_and_reports_executable_once() -> Result<()> {
        let Some(local) = std::env::var_os("EQ_PROXY_PACKAGE") else {
            return Ok(());
        };
        let temp = tempfile::tempdir()?;
        let game = temp.path().join("My EQ");
        fs::create_dir(&game)?;
        let mut setup = Setup {
            parent: Some(temp.path().to_owned()),
            local: Some(local.into()),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        for approve in [false, true] {
            let review =
                setup.preview(&game, || panic!("Local install uses no network settings"))?;
            assert!(!review.plan.destination().exists());
            setup.review = Some(review);
            for key in [None, None] {
                assert_eq!(frame(&ctx, &mut setup, &game, key), None);
            }
            assert!(setup.busy() && setup.job.is_none());
            if approve {
                for key in [Some(Tab), None] {
                    assert_eq!(frame(&ctx, &mut setup, &game, key), None);
                }
            }
            assert_eq!(frame(&ctx, &mut setup, &game, Some(Enter)), None);
            assert_eq!(setup.busy(), approve);
            if !approve {
                assert!(!temp.path().join(FOLDER).exists());
                assert_eq!(frame(&ctx, &mut setup, &game, None), None);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        let executable = loop {
            if let Some(path) = frame(&ctx, &mut setup, &game, None) {
                break path;
            }
            assert!(
                setup.busy() && Instant::now() < deadline,
                "{:?}",
                setup.error
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            executable,
            temp.path()
                .join(FOLDER)
                .join(proxy_install::executable_name())
        );
        assert!(executable.is_file() && !setup.busy());
        assert_eq!(frame(&ctx, &mut setup, &game, None), None);
        assert_eq!(fs::read_dir(&game)?.count(), 0);
        Ok(())
    }
}
