//! P99 version discovery, package review and managed updates.
use crate::view::*;
use anyhow::{Context, Result};
use eframe::egui::{self, Ui};
use eq_install::{
    Control,
    titanium::{
        self,
        p99::{self, Package},
    },
    transfers::Settings,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

enum ResultPage {
    Current,
    Latest(u32),
    Preview(Box<p99::update::Plan>, Package),
    Available(Package),
    Updated,
}
struct Task {
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<ResultPage>>,
}
impl Drop for Task {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Panel {
    latest: Option<u32>,
    reviewed: Option<Box<p99::update::Plan>>,
    task: Option<Task>,
    pub package: Option<Package>,
    message: Option<String>,
    failed: bool,
    copied: bool,
}

pub fn installed(root: &Path) -> Option<u32> {
    let buf = titanium::read_inventory(root).ok()??;
    match titanium::profile::inspect(&buf).ok()? {
        titanium::profile::Profile::Project1999(version) => Some(version),
        titanium::profile::Profile::Stock => None,
    }
}

pub fn describe(ui: &mut Ui, package: &Package) {
    ui.strong(format!(
        "Project 1999 v{}   /   {} files",
        package.version(),
        package.files().len()
    ));
    ui.label(package.source());
    if let Some(warning) = package.warning() {
        ui.colored_label(GOLD, warning);
    }
    if package.version() == 62 {
        ui.colored_label(MINT, "Matches the built-in SHA-256 for v62.");
    } else {
        ui.colored_label(GOLD,"New release. The publisher and contents have no built-in verification. Use only an official package you trust.");
    }
    ui.colored_label(
        GOLD,
        "Contains dsetup.dll and may include a launch script. Setup runs neither.",
    );
    ui.collapsing("Package contents and SHA-256", |ui| {
        ui.label(package.digest());
        egui::ScrollArea::vertical()
            .id_salt("patch files")
            .max_height(144.)
            .show(ui, |ui| {
                for name in package.files() {
                    ui.label(name);
                }
            });
    });
}

impl Panel {
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }
    fn start(&mut self, action: impl FnOnce(&Control<'_>) -> Result<ResultPage> + Send + 'static) {
        self.message = None;
        self.failed = false;
        self.copied = false;
        self.reviewed = None;
        self.package = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (tx, result) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(action(&Control {
                cancel: &stop,
                progress: &|_, _| {},
            }));
        });
        self.task = Some(Task { cancel, result });
    }
    pub fn check(&mut self, dir: PathBuf, current: Option<u32>, settings: Result<Settings>) {
        self.start(move |control| {
            let settings = settings
                .context("Resolve the saved download settings before checking for updates.")?;
            Ok(match p99::check(&dir, current, settings, control)? {
                Some(pkg) => ResultPage::Available(pkg),
                None => ResultPage::Current,
            })
        });
    }
    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        if let Some(task) = &self.task {
            match task.result.try_recv() {
                Ok(result) => {
                    self.task = None;
                    match result {
                        Ok(ResultPage::Available(pkg)) => self.package = Some(pkg),
                        Ok(ResultPage::Latest(v)) => self.latest = Some(v),
                        Ok(ResultPage::Preview(plan, pkg)) => {
                            self.reviewed = Some(plan);
                            self.package = Some(pkg);
                        }
                        Ok(ResultPage::Current) => {
                            self.message = Some("The installed server files are current.".into())
                        }
                        Ok(ResultPage::Updated) => {
                            self.message = Some(
                                "P99 files updated. The new inventory is ready for verification."
                                    .into(),
                            );
                            return true;
                        }
                        Err(e) => {
                            self.failed = true;
                            self.message = Some(format!("{e:#}"));
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.task = None;
                    self.message =
                        Some("The server files worker stopped. Recheck the installation.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Processing Project 1999 files…");
                        if ui.button("Cancel").clicked()
                            || ui.ctx().input(|i| i.viewport().close_requested())
                        {
                            task.cancel.store(true, Ordering::Relaxed);
                            ui.ctx()
                                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(125));
                }
            }
        }
        if let Some(msg) = &self.message {
            ui.colored_label(GOLD, msg);
            if self.failed
                && self.package.is_none()
                && let Ok(cwd) = std::env::current_dir()
            {
                let path = cwd.display().to_string();
                ui.horizontal_wrapped(|ui| {
                    // Only link to the fixed official home page. Do not use a URL from an error or listing.
                    ui.hyperlink_to(
                        "Open Project 1999 in browser",
                        "https://www.project1999.com/",
                    );
                    if ui
                        .button(if self.copied {
                            "Folder path copied"
                        } else {
                            "Copy folder path"
                        })
                        .clicked()
                    {
                        ui.ctx().copy_text(path.clone());
                        self.copied = true;
                    }
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("ZIP folder    {path}")).color(MUTED),
                    )
                    .truncate(),
                )
                .on_hover_text(path);
            }
        }
        if let Some(pkg) = &self.package {
            describe(ui, pkg);
        }
        false
    }
}

#[derive(Default)]
pub struct Updates {
    version: Option<u32>,
    panel: Panel,
    confirm: bool,
    checking_site: bool,
    pub changed: bool,
}

#[test]
fn browser_fallback_requires_click_and_uses_only_the_fixed_homepage() {
    use egui::{Event, Modifiers, OutputCommand, PointerButton};
    let ctx = egui::Context::default();
    let mut panel = Panel {
        message: Some("HTTP 403 from https://untrusted.invalid/".into()),
        failed: true,
        ..Default::default()
    };
    let mut frame = |events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                panel.draw(ui);
            },
        );
        output.textures_delta.clear();
        output
    };
    let first = frame(vec![]);
    assert!(first.platform_output.commands.is_empty());
    let mut click = |label: &str| {
        let pos = first
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("fallback action");
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }));
        frame(events).platform_output.commands
    };
    assert!(
        matches!(click("Open Project 1999 in browser").as_slice(),[OutputCommand::OpenUrl(url)] if url.url=="https://www.project1999.com/")
    );
    assert!(
        matches!(click("Copy folder path").as_slice(),[OutputCommand::CopyText(path)] if path==&std::env::current_dir().unwrap().display().to_string())
    );
}

impl Updates {
    pub fn visible(&self) -> bool {
        self.version.is_some()
    }

    pub fn resume(&mut self, root: &Path) {
        *self = Self {
            version: installed(root),
            ..Default::default()
        };
    }

    pub fn open(&mut self, root: &Path) {
        self.resume(root);
        if self.version.is_some() {
            self.checking_site = true;
            self.panel
                .start(|control| Ok(ResultPage::Latest(p99::latest(control)?)));
        }
    }

    /// Return true while the update has exclusive use of the installation.
    pub fn draw(&mut self, ui: &mut Ui, root: &Path, proxy_closed: bool) -> bool {
        let Some(current) = self.version else {
            return false;
        };
        let idle = !self.panel.busy();
        card(ui, |ui| {
            ui.strong(format!("Project 1999   /   v{current} installed"));
            if self.panel.draw(ui) {
                self.version = installed(root);
                self.panel.latest = None;
                self.changed = true;
            }
            if let Some(new) = self.panel.latest
                && new > current
            {
                ui.colored_label(GOLD, format!("Project 1999 lists a newer release, v{new}."));
            }
            if self.panel.latest.is_some_and(|v| v <= current) && self.panel.message.is_none() {
                ui.colored_label(MINT, "No newer release listed.");
            }
            if !proxy_closed {
                ui.label("Close the proxy and game before updating.");
            }
            if self.panel.reviewed.is_none()
                && ui
                    .add_enabled(
                        idle && proxy_closed,
                        egui::Button::new("Check and fetch newer files for review"),
                    )
                    .clicked()
            {
                self.checking_site = false;
                let root = root.to_owned();
                self.panel.start(move |control| {
                    let settings = eq_install::transfer_settings_path()
                        .and_then(|p| eq_install::transfers::load(&p))?;
                    let Some(pkg) = p99::check(&root, Some(current), settings, control)? else {
                        return Ok(ResultPage::Current);
                    };
                    let plan = p99::update::preview(&root, pkg.clone(), control)?;
                    Ok(ResultPage::Preview(Box::new(plan), pkg))
                });
            }
            if let Some(plan) = &self.panel.reviewed {
                ui.label("These files will change. Login routing is preserved.");
                egui::ScrollArea::vertical()
                    .id_salt("p99 changes")
                    .max_height(140.)
                    .show(ui, |ui| {
                        for file in plan.changes() {
                            ui.label(file);
                        }
                    });
                storage(ui, plan.budgets(), None);
                if primary(ui, "Review update", proxy_closed && !self.confirm) {
                    self.confirm = true;
                }
                if !self.confirm && ui.button("Discard update").clicked() {
                    self.panel = Panel::default();
                }
            }
        });
        if self.confirm
            && let Some(plan) = self.panel.reviewed.as_ref()
        {
            let answer = confirmation(ui.ctx(), "Back up and install update", |ui| {
                ui.heading(format!("Install P99 v{}?", plan.version()));
                ui.label(root.display().to_string());
                ui.label("Close EQ and the proxy. Changed files will be backed up before replacement. A new DLL can run code when you next start EQ.");
                ui.colored_label(
                    GOLD,
                    "Only approve files you trust. This version has no built-in checksum.",
                );
            });
            if let Some(yes) = answer {
                self.confirm = false;
                if yes
                    && proxy_closed
                    && let Some(plan) = self.panel.reviewed.take()
                {
                    self.checking_site = false;
                    self.panel.start(move |control| {
                        p99::update::apply(&plan, control)?;
                        Ok(ResultPage::Updated)
                    });
                }
            }
        }
        self.confirm || self.panel.reviewed.is_some() || (self.panel.busy() && !self.checking_site)
    }
}

#[test]
fn resuming_managed_game_offers_updates_without_checking_site() -> Result<()> {
    let temp = tempfile::tempdir()?;
    std::fs::write(
        temp.path().join(titanium::INVENTORY),
        br#"{"revision":"titanium-p99-v62"}"#,
    )?;
    assert!(installed(temp.path()).is_none());
    let mut updates = Updates::default();
    let files = ["eqgame.exe", "dsetup.dll", "spells_us.txt"].map(|path| {
        serde_json::json!({
            "path":path, "component":if path=="eqgame.exe" {"titanium"} else {"p99-v62"},
            "size":3,"kind":"required","sha256":"0".repeat(64)
        })
    });
    let doc = serde_json::json!({
        "schema":1,"generation":"titanium","revision":"titanium-p99-v62",
        "profiles":[{"id":"titanium","server":"p99","executable":"original","components":["titanium","p99-v62"]}],
        "components":[{"id":"titanium"},{"id":"p99-v62"}],"files":files
    });
    std::fs::write(
        temp.path().join(titanium::INVENTORY),
        serde_json::to_vec(&doc)?,
    )?;
    updates.resume(temp.path());
    assert_eq!(updates.version, Some(62));
    assert!(!updates.panel.busy() && !updates.checking_site);
    Ok(())
}
