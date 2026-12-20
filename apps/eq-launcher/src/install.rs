//! Guided, full-media setup. This flow cannot repair an existing installation.
mod patch;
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
    Installed(PathBuf),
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

struct DiscPrompt {
    number: usize,
    reason: Option<String>,
    reply: mpsc::Sender<PathBuf>,
}

// Each disc has its own reply channel. A stale click cannot acknowledge a
// later request, and cancelling or dropping the UI releases the worker.
fn request_disc(
    first: &mut Option<PathBuf>,
    prompts: &mpsc::Sender<DiscPrompt>,
    cancel: &AtomicBool,
    number: usize,
    reason: Option<&str>,
) -> Result<PathBuf> {
    ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
    if let Some(drive) = first.take()
        && number == 1
        && reason.is_none()
    {
        return Ok(drive);
    }
    let (reply, answer) = mpsc::channel();
    prompts
        .send(DiscPrompt {
            number,
            reason: reason.map(str::to_owned),
            reply,
        })
        .map_err(|_| anyhow::anyhow!("Setup closed"))?;
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(path) => {
                ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
                return Ok(path);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("Setup closed"),
        }
    }
}

struct Worker {
    drive: Option<PathBuf>,
    prompts: mpsc::Receiver<DiscPrompt>,
    prompt: Option<DiscPrompt>,
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<PathBuf>>,
}

impl Worker {
    fn start(plan: Plan) -> Self {
        let drive = match plan.source() {
            Source::Cds(path) => Some(path.clone()),
            _ => None,
        };
        let mut first = drive.clone();
        let (ask, prompts) = mpsc::channel();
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
            let result = titanium::install_with_discs(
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
                &mut |number, reason| request_disc(&mut first, &ask, &cancel, number, reason),
            );
            let _ = tx.send(result.map(|()| target));
        });
        Self {
            drive,
            prompts,
            prompt: None,
            progress,
            stop,
            result,
        }
    }

    fn disc_prompt(&mut self, ui: &mut Ui) -> bool {
        if self.prompt.is_none() {
            self.prompt = self.prompts.try_recv().ok();
        }
        let Some(prompt) = &self.prompt else {
            return false;
        };
        ui.heading(format!("Insert Titanium disc {} of 5", prompt.number));
        if let Some(reason) = &prompt.reason {
            ui.colored_label(GOLD, reason);
        }
        ui.label("Wait for the disc to mount. Choose its root folder if the location changed.");
        folder(ui, "Disc drive", &mut self.drive);
        let label = if prompt.reason.is_some() {
            "Retry disc"
        } else {
            "Read disc"
        };
        if primary(ui, label, self.drive.is_some())
            && let Some(path) = self.drive.clone()
        {
            let _ = prompt.reply.send(path);
            self.prompt = None;
        }
        true
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum Media {
    Archive,
    Isos(Vec<PathBuf>),
    Cds(Option<PathBuf>),
}

pub struct Wizard {
    p99: bool,
    release: Option<eq_install::manifest::P99Release>,
    patch: Option<patch::Review>,
    parent: Option<PathBuf>,
    name: String,
    media: Media,
    plan: Option<Plan>,
    message: Option<String>,
    worker: Option<Worker>,
    installed: Option<PathBuf>,
    limits: Settings,
    preferences: Result<PathBuf>,
    saved: Option<Settings>,
    settings_error: Option<String>,
}

impl Default for Wizard {
    fn default() -> Self {
        Self::with_preferences(eq_install::transfer_settings_path())
    }
}

impl Wizard {
    pub fn for_release(release: Option<eq_install::manifest::P99Release>) -> Self {
        Self {
            p99: release.is_some(),
            release,
            ..Self::default()
        }
    }

    fn with_preferences(preferences: Result<PathBuf>) -> Self {
        let stored = preferences
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))
            .and_then(|path| transfers::load(path));
        let (saved, settings_error) = match stored {
            Ok(settings) => (Some(settings), None),
            Err(e) => (None, Some(format!("Cannot read transfer limits. {e:#}"))),
        };
        Self {
            p99: true,
            release: eq_install::manifest::bundled_p99().ok(),
            patch: None,
            preferences,
            limits: saved.unwrap_or_default(),
            saved,
            settings_error,
            parent: None,
            name: "EverQuest Titanium".into(),
            media: Media::Archive,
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
            self.saved.is_some() || (!self.p99 && !matches!(self.media, Media::Archive)),
            "Unable to read the saved download limit. Resolve the settings error before downloading."
        );
        titanium::preview_with_settings(
            &parent.join(&self.name),
            match &self.media {
                Media::Archive => Source::Archive,
                Media::Isos(paths) => Source::Isos(paths.clone()),
                Media::Cds(Some(path)) => Source::Cds(path.clone()),
                Media::Cds(None) => anyhow::bail!("Choose the root folder of disc 1."),
            },
            self.limits,
        )
    }

    fn start_review(&mut self) -> Result<()> {
        let plan = self.preview()?;
        if self.p99 {
            let release = self
                .release
                .clone()
                .ok_or_else(|| anyhow::anyhow!("No P99 release in the trusted file list."))?;
            self.patch = Some(patch::Review::start(plan, release)?);
        } else {
            self.plan = Some(plan);
        }
        Ok(())
    }

    fn limits_ui(&mut self, ui: &mut Ui) {
        let mut commit = false;
        field(ui, "Transfer limits", |ui| {
            ui.horizontal_wrapped(|ui| {
                commit = transfer_fields(ui, &mut self.limits, transfers::MAX_MB_PER_SEC);
            });
        });
        if let Some(error) = &self.settings_error {
            field(ui, "Preferences", |ui| {
                ui.colored_label(GOLD, error);
                commit |= ui.button("Save displayed limits").clicked();
            });
        }
        if commit && self.saved != Some(self.limits) {
            self.save_limits();
        }
    }

    fn save_limits(&mut self) {
        match self
            .preferences
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))
            .and_then(|p| transfers::save(p, self.limits))
        {
            Ok(()) => {
                self.saved = Some(self.limits);
                self.settings_error = None;
            }
            Err(e) => {
                self.settings_error = Some(format!("Could not save limits. {e:#}"));
            }
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        form_card(ui, |ui| {
            field(ui, "Media", |ui| {
                ui.horizontal_wrapped(|ui| {
                    if choice(ui, matches!(self.media, Media::Archive), "Internet Archive")
                        .clicked()
                    {
                        self.media = Media::Archive;
                        self.message = None;
                    }
                    if choice(ui, matches!(self.media, Media::Isos(_)), "Local ISOs").clicked()
                        && let Some(paths) = rfd::FileDialog::new()
                            .add_filter("Titanium discs", &["iso"])
                            .pick_files()
                    {
                        self.media = Media::Isos(paths);
                        self.message = None;
                    }
                    let discs = matches!(self.media, Media::Cds(_));
                    if choice(ui, discs, "Physical CDs").clicked() && !discs {
                        self.media = Media::Cds(None);
                        self.message = None;
                    }
                });
                match &self.media {
                    Media::Archive => {
                        ui.colored_label(MUTED, "3.38 GiB download after confirmation")
                            .on_hover_text(titanium::URL);
                    }
                    Media::Isos(paths) => {
                        ui.collapsing(format!("Selected disc images ({})", paths.len()), |ui| {
                            for path in paths {
                                ui.label(path.display().to_string());
                            }
                        });
                    }
                    Media::Cds(_) => (),
                }
            });
            if let Media::Cds(drive) = &mut self.media
                && folder(ui, "Disc 1 drive", drive)
            {
                self.message = None;
            }
            self.limits_ui(ui);
            field(ui, "", |ui| {
                ui.colored_label(
                    MUTED,
                    if matches!(self.media, Media::Cds(_)) {
                        "Insert disc 1 and choose its root folder. Setup will ask for each CD."
                    } else {
                        "Use a matching five-disc set you’re authorized to install."
                    },
                )
            });
        });
        form_card(ui, |ui| {
            if folder(ui, "Parent folder", &mut self.parent) {
                self.message = None;
            }
            field(ui, "Folder name", |ui| {
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.name)
                            .desired_width(f32::INFINITY)
                            .hint_text("Enter a new folder name"),
                    )
                    .changed()
                {
                    self.message = None;
                }
                if let Some(parent) = &self.parent {
                    let path = parent.join(&self.name).display().to_string();
                    ui.add(egui::Label::new(egui::RichText::new(&path).color(MUTED)).truncate())
                        .on_hover_text(path);
                } else {
                    ui.colored_label(MUTED, "Setup stops if this folder already exists.");
                }
            });
            ui.separator();
            field(ui, "Server files", |ui| {
                ui.collapsing("Profiles and requirements", |ui| {
                    ui.label("Use all five Titanium CDs, five local ISOs or Internet Archive. Customize the installation in Files & packs.");
                    ui.label("Project 1999 needs Titanium and a reviewed P99 package, including dsetup.dll and spells_us.txt.");
                    ui.label("Titanium Client runs on Windows or Linux with Wine. MA Client requires an x64 Windows or Linux build. Offline viewing needs no server package.");
                    ui.colored_label(MUTED, "Quarm requires TAKP media. Setup is unavailable.");
                    ui.colored_label(MUTED, "RoF2 is a separate generation. No setup or launch profile is available.");
                });
                if ui.add_enabled(self.release.is_some(), egui::Checkbox::new(&mut self.p99, "Include P99 Files"))
                    .on_disabled_hover_text("No P99 package is listed in the trusted manifest.")
                    .on_hover_text("Review checks for a matching local ZIP before downloading. Clear for stock Titanium.")
                    .changed() {
                    self.message = None;
                }
            });
        });
        let needed = if matches!(self.media, Media::Cds(None)) {
            Some("Choose the root folder of disc 1.")
        } else if matches!(&self.media,Media::Isos(paths) if paths.len()!=5) {
            Some("Select five local ISOs to continue.")
        } else if self.parent.is_none() {
            Some("Choose a parent folder to continue.")
        } else if self.name.is_empty() {
            Some("Enter a new folder name.")
        } else {
            None
        };
        ui.horizontal_wrapped(|ui| {
            if primary(ui, "Review installation", needed.is_none()) {
                self.message = None;
                if let Err(err) = self.start_review() {
                    self.message = Some(format!("{err:#}"));
                }
            }
            if let Some(reason) = needed {
                ui.colored_label(MUTED, reason);
            } else if self.p99
                && let Some(release) = &self.release
            {
                ui.colored_label(
                    MUTED,
                    format!(
                        "Fetches P99 v{} if needed ({:.1} MiB).",
                        release.version,
                        release.size as f64 / 1048576.
                    ),
                );
            } else {
                ui.colored_label(MUTED, "Review disk space before installing.");
            }
        });
    }

    fn confirmation(&mut self, ctx: &egui::Context) {
        let Some(plan) = &self.plan else { return };
        let opening = ctx.memory(|m| m.top_modal_layer().is_none());
        let dialog=egui::Modal::new(egui::Id::new("titanium confirm")).show(ctx,|ui|{
            ui.set_width(458.);
            ui.heading("Install EverQuest Titanium?");
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height()-155.).clamp(100.,305.)).show(ui,|ui|{
                if matches!(plan.source(), Source::Archive) {
                    ui.label("Download 3.38 GiB from Internet Archive over HTTPS.");
                    ui.label("Setup removes temporary media when it finishes.");
                    match plan.settings().max_download_mb_per_sec {
                        0=>ui.strong("Unlimited download speed"),
                        limit=>ui.strong(format!("Download limit  {limit} MB/s")),
                    };
                } else if let Source::Cds(drive) = plan.source() {
                    ui.label("Read and verify five physical CDs, one at a time.");
                    ui.label(format!("Disc 1 drive  {}",drive.display()));
                } else {
                    ui.label("Read five local disc images.");
                }
                ui.strong("New folder");
                ui.label(plan.destination().display().to_string());
                ui.label("Install 4,867 game files, including executables, and a local verification inventory. No installer or game will run.");
                if let Some(pkg)=plan.p99_package(){
                    crate::server_files::describe(ui,pkg);
                    ui.label("Replaced stock files and five conflicting zone files will be saved under Titanium.stock. No existing installation will be changed.");
                }
                storage(ui,std::slice::from_ref(plan.budget()),None);
                if matches!(plan.source(),Source::Cds(_)) {
                    ui.colored_label(GOLD,"Use the matching five-disc set. Setup reads data only and never runs the disc installer.");
                } else {
                    ui.colored_label(GOLD,"The checksums identify this Archive copy. Publisher authenticity has not been established.");
                }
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
        let Some(worker) = &mut self.worker else {
            return;
        };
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
                    if worker.stop.load(Ordering::Relaxed) || !worker.disc_prompt(ui) {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.strong(p.stage);
                        });
                        if p.total > 0 {
                            ui.add(
                                egui::ProgressBar::new(p.done as f32 / p.total as f32)
                                    .show_percentage(),
                            );
                            // The smallest physical cabinet header is just under
                            // 500 KiB. File counts stay below the package limits.
                            let line = if p.total > 100_000 {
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

    pub fn draw(&mut self, ui: &mut Ui, to_play: bool) -> Action {
        let mut action = Action::Stay;
        if self.worker.is_none() && back_link(ui, to_play, self.plan.is_none()) {
            return Action::Back;
        }
        ui.heading("New Titanium installation");
        if let Some(review) = &mut self.patch {
            if let Some(result) = review.poll(ui) {
                self.patch = None;
                match result {
                    Ok(plan) => self.plan = Some(plan),
                    Err(error) => self.message = Some(error.to_string()),
                }
                ui.ctx().request_repaint();
            }
            return Action::Stay;
        }
        if self.worker.is_some() {
            self.progress(ui);
            // Publish the selection immediately, even if the user closes
            // the success screen before choosing Play or Verify.
            if let Some(path) = &self.installed {
                return Action::Installed(path.clone());
            }
            return Action::Stay;
        }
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
                    if ui.button("Verify installed files").clicked() {
                        action = Action::Verify(path.clone());
                    }
                });
            } else {
                self.settings(ui);
                if let Some(msg) = &self.message {
                    ui.colored_label(GOLD, msg);
                }
            }
        });
        self.confirmation(ui.ctx());
        action
    }
}
