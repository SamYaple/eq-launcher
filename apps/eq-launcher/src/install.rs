//! Guided, full-media setup. This flow cannot repair an existing installation.
#[cfg(test)]
mod tests;

use crate::view::*;
use anyhow::{Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{
    Control,
    titanium::{self, Plan, Source},
    transfers::{self, Settings},
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

pub enum Action {
    Back,
    Verify(PathBuf),
    Play(PathBuf),
    Stay,
}

#[derive(Clone, Copy)]
struct Progress {
    stage: &'static str,
    done: usize,
    total: usize,
}

struct Worker {
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<PathBuf>>,
}

impl Worker {
    fn start(plan: Plan) -> Self {
        let (tx, result) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let progress = Arc::new(Mutex::new(Progress {
            stage: "Rechecking space",
            done: 0,
            total: 0,
        }));
        let state = progress.clone();
        std::thread::spawn(move || {
            let target = plan.destination().to_owned();
            let result = titanium::install(
                plan,
                &Control {
                    cancel: &cancel,
                    progress: &|done, total| {
                        let mut p = state.lock().unwrap();
                        p.done = done;
                        p.total = total;
                    },
                },
                &|stage| {
                    *state.lock().unwrap() = Progress {
                        stage,
                        done: 0,
                        total: 0,
                    }
                },
            );
            let _ = tx.send(result.map(|()| target));
        });
        Self {
            progress,
            stop,
            result,
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct Wizard {
    p99: bool,
    patch: crate::server_files::Panel,
    parent: Option<PathBuf>,
    name: String,
    source: Source,
    plan: Option<Plan>,
    message: Option<String>,
    worker: Option<Worker>,
    installed: Option<PathBuf>,
    limits: Settings,
    saved: Option<Settings>,
    settings_error: Option<String>,
}

impl Default for Wizard {
    fn default() -> Self {
        let stored = eq_install::transfer_settings_path().and_then(|path| transfers::load(&path));
        let (saved, settings_error) = match stored {
            Ok(settings) => (Some(settings), None),
            Err(e) => (None, Some(format!("Cannot read transfer limits. {e:#}"))),
        };
        Self {
            p99: false,
            patch: Default::default(),
            limits: saved.unwrap_or_default(),
            saved,
            settings_error,
            parent: None,
            name: "EverQuest Titanium".into(),
            source: Source::Archive,
            plan: None,
            message: None,
            worker: None,
            installed: None,
        }
    }
}

impl Wizard {
    fn preview(&self) -> Result<Plan> {
        let parent = self
            .parent
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Choose a parent folder"))?;
        ensure!(
            !self.name.contains(['/', '\\']),
            "Enter one new folder name"
        );
        eq_install::manifest::validate_path(&self.name)?;
        ensure!(
            self.saved.is_some() || !matches!(self.source, Source::Archive),
            "Unable to read the saved download limit. Resolve the settings error before downloading."
        );
        let plan = titanium::preview_with_settings(
            &parent.join(&self.name),
            self.source.clone(),
            self.limits,
        )?;
        if self.p99 {
            plan.with_p99(
                self.patch
                    .package
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Check P99 files first."))?,
            )
        } else {
            Ok(plan)
        }
    }

    fn limits_ui(&mut self, ui: &mut Ui) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong("Download limit");
            let rate = &mut self.limits.max_download_mb_per_sec;
            ui.add(
                egui::DragValue::new(rate)
                    .range(0..=transfers::MAX_MB_PER_SEC)
                    .suffix(" MB/s"),
            )
            .on_hover_text("Click to enter a speed in megabytes per second. Zero means unlimited.");
            ui.colored_label(MUTED, "0 means unlimited");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Max torrent connections");
            ui.add(
                egui::DragValue::new(&mut self.limits.max_torrent_connections)
                    .range(1..=transfers::MAX_CONNECTIONS),
            );
            ui.colored_label(MUTED, "Saved for future torrent support");
        });
        let dirty = self.saved != Some(self.limits);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(dirty, egui::Button::new("Save limits"))
                .clicked()
            {
                match eq_install::transfer_settings_path()
                    .and_then(|p| transfers::save(&p, self.limits))
                {
                    Ok(()) => {
                        self.saved = Some(self.limits);
                        self.settings_error = None;
                    }
                    Err(e) => self.settings_error = Some(format!("Could not save limits. {e:#}")),
                }
            }
            if self.saved == Some(self.limits) {
                ui.colored_label(MUTED, "Applies to future downloads on this computer");
            } else if self.saved.is_some() {
                ui.colored_label(MUTED, "Unsaved changes apply to this download only");
            }
        });
        if let Some(error) = &self.settings_error {
            ui.colored_label(GOLD, error);
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.strong("1   /   Choose installation media");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_label(matches!(self.source, Source::Archive), "Internet Archive")
                    .clicked()
                {
                    self.source = Source::Archive;
                }
                if ui
                    .selectable_label(matches!(self.source, Source::Zip(_)), "Local ZIP…")
                    .clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Titanium ZIP", &["zip"])
                        .pick_file()
                {
                    self.source = Source::Zip(path);
                }
                if ui
                    .selectable_label(matches!(self.source, Source::Isos(_)), "Five local ISOs…")
                    .clicked()
                    && let Some(paths) = rfd::FileDialog::new()
                        .add_filter("Titanium discs", &["iso"])
                        .pick_files()
                {
                    self.source = Source::Isos(paths);
                }
            });
            match &self.source {
                Source::Archive => {
                    ui.label("EverQuest Titanium CDs  ·  3.38 GiB download");
                    ui.colored_label(MUTED,"Downloads the five-disc ZIP from archive.org after confirmation. Temporary media are removed when setup finishes.").on_hover_text(titanium::URL);
                    self.limits_ui(ui);
                }
                Source::Zip(path) => {
                    ui.label(path.display().to_string());
                }
                Source::Isos(paths) => {
                    for path in paths {
                        ui.label(path.display().to_string());
                    }
                }
            }
            ui.label("Use media you are authorized to install. Only the matching five-disc set is supported.");
        });
        ui.add_space(8.);
        card(ui, |ui| {
            ui.strong("2   /   Choose a new installation folder");
            folder(ui, "Parent folder", &mut self.parent);
            ui.horizontal(|ui| {
                ui.label("New folder name");
                ui.text_edit_singleline(&mut self.name);
            });
            if let Some(parent) = &self.parent {
                ui.colored_label(MUTED, parent.join(&self.name).display().to_string());
            }
            ui.label("Setup will stop if this folder already exists.");
        });
        ui.add_space(8.);
        card(ui, |ui| {
            if ui
                .checkbox(&mut self.p99, "Include Project 1999 server files")
                .changed()
            {
                self.patch = Default::default();
                self.message = None;
            }
            if self.p99 {
                ui.label("Check project1999.com for the current ZIP. Reuse a matching copy in the working directory or download it for review.");
                if ui
                    .add_enabled(
                        self.parent.is_some() && !self.patch.busy(),
                        egui::Button::new("Check P99 files and fetch if needed"),
                    )
                    .clicked()
                    && let Some(parent) = self.parent.clone()
                {
                    let settings = self
                        .saved
                        .map(|_| self.limits)
                        .ok_or_else(|| anyhow::anyhow!("Invalid transfer settings"));
                    self.patch.check(parent, None, settings);
                }
                self.patch.draw(ui);
            }
        });
        ui.add_space(8.);
        if primary(
            ui,
            "Review installation…",
            self.parent.is_some() && (!self.p99 || self.patch.package.is_some()),
        ) {
            self.message = None;
            match self.preview() {
                Ok(plan) => self.plan = Some(plan),
                Err(err) => self.message = Some(format!("{err:#}")),
            }
        }
    }

    fn confirmation(&mut self, ctx: &egui::Context) {
        let Some(plan) = &self.plan else { return };
        let opening = ctx.memory(|m| m.top_modal_layer().is_none());
        let dialog=egui::Modal::new(egui::Id::new("titanium confirm")).show(ctx,|ui|{
            ui.set_width(458.);
            ui.heading("Install EverQuest Titanium?");
            egui::ScrollArea::vertical().max_height(305.).show(ui,|ui|{
                match plan.source() {
                    Source::Archive=>{
                        ui.label("Download 3.38 GiB from Internet Archive over HTTPS.");
                        match plan.settings().max_download_mb_per_sec {
                            0=>ui.strong("Unlimited download speed"),
                            limit=>ui.strong(format!("Download limit  {limit} MB/s")),
                        };
                    }
                    Source::Zip(p)=>{ui.label(format!("Read local ZIP  {}",p.display()));}
                    Source::Isos(_)=>{ui.label("Read five local disc images.");}
                }
                ui.strong("New folder");
                ui.label(plan.destination().display().to_string());
                ui.label("Install 4,867 game files, including executables, and a local verification inventory. No installer or game will run.");
                if let Some(pkg)=plan.p99_package(){
                    crate::server_files::describe(ui,pkg);
                    ui.label("Replaced stock files and five conflicting zone files will be saved under Titanium.stock. No existing installation will be changed.");
                }
                storage(ui,std::slice::from_ref(plan.budget()),None);
                ui.colored_label(GOLD,"The checksums identify this Archive copy. Publisher authenticity has not been established.");
            });
            ui.separator();
            ui.horizontal(|ui|{
                let cancel=ui.button("Cancel");
                if opening {cancel.request_focus();}
                let label=if matches!(plan.source(),Source::Archive) {"Download and install"} else {"Install from media"};
                let yes=ui.button(label);
                if cancel.clicked(){Some(false)}
                else if yes.clicked() && !yes.double_clicked() && !yes.triple_clicked(){Some(true)}
                else {None}
            }).inner
        });
        if dialog.should_close() || dialog.inner == Some(false) {
            self.plan = None;
        } else if dialog.is_top_modal && !dialog.any_popup_open && dialog.inner == Some(true) {
            self.worker = self.plan.take().map(Worker::start);
            ctx.request_repaint();
        }
    }

    fn progress(&mut self, ui: &mut Ui) {
        let Some(worker) = &self.worker else { return };
        // Wait for the worker to finish removing its temporary files before exit.
        let closing = ui.ctx().input(|i| i.viewport().close_requested());
        if closing {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            worker.stop.store(true, Ordering::Relaxed);
        }
        let result = match worker.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                "Setup stopped unexpectedly. Check the destination."
            )),
            Err(mpsc::TryRecvError::Empty) => {
                let p = *worker.progress.lock().unwrap();
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.strong(p.stage);
                    });
                    if p.total > 0 {
                        ui.add(
                            egui::ProgressBar::new(p.done as f32 / p.total as f32)
                                .show_percentage(),
                        );
                        let line = if p.total > 1_000_000 {
                            format!(
                                "{:.1} / {:.1} MiB",
                                p.done as f64 / 1048576.,
                                p.total as f64 / 1048576.
                            )
                        } else {
                            format!("{} / {} files", p.done, p.total)
                        };
                        ui.label(line);
                    }
                    if worker.stop.load(Ordering::Relaxed) {
                        ui.label("Cancelling and cleaning up temporary files…");
                    } else if ui.button("Cancel installation").clicked() {
                        worker.stop.store(true, Ordering::Relaxed);
                    }
                });
                ui.ctx().request_repaint_after(Duration::from_millis(120));
                return;
            }
        };
        match result {
            Ok(path) => self.installed = Some(path),
            Err(_) if worker.stop.load(Ordering::Relaxed) => {
                self.message = Some("Installation cancelled.".into())
            }
            Err(err) => self.message = Some(format!("Setup stopped. {err:#}")),
        }
        self.worker = None;
        ui.ctx().request_repaint();
    }

    pub fn draw(&mut self, ui: &mut Ui) -> Action {
        ui.heading("New Titanium installation");
        ui.label("Install Titanium into a new folder. Optionally include Project 1999 files, then set up SSO.");
        ui.add_space(8.);
        if self.worker.is_some() {
            self.progress(ui);
            return Action::Stay;
        }
        let mut action = Action::Stay;
        ui.add_enabled_ui(self.plan.is_none(), |ui| {
            if let Some(path) = &self.installed {
                card(ui, |ui| {
                    ui.colored_label(MINT, "Installation complete  ·  All staged files verified");
                    ui.label(path.display().to_string());
                    ui.label(
                        "The local inventory records these media files. Keep it for future checks.",
                    );
                    if primary(ui, "Continue to Play & SSO", true) {
                        action = Action::Play(path.clone());
                    }
                    if ui.button("Open in installation health").clicked() {
                        action = Action::Verify(path.clone());
                    }
                });
            } else {
                self.settings(ui);
                if let Some(msg) = &self.message {
                    ui.colored_label(GOLD, msg);
                }
            }
            if ui.button("Back to installation health").clicked() {
                action = Action::Back;
            }
        });
        self.confirmation(ui.ctx());
        action
    }
}
