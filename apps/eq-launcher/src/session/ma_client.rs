//! MA Client release checks and installation never start a game. The only
//! handoff to Play is an executable path selected in the foreground.
use crate::view::{GOLD, MINT, MUTED, back_link, confirmation, primary};
use anyhow::{Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{
    Control,
    ma_store::Asset,
    ma_update::{self, Plan, UpdateMode},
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

struct Local {
    current: Result<Option<(Asset, PathBuf)>>,
    previous: Option<Asset>,
    mode: Option<UpdateMode>,
}

impl Local {
    fn read(control: &Control<'_>) -> Result<Self> {
        // Rollback verifies the previous release independently of this file.
        let current = ma_update::current(control);
        ensure!(
            !control.cancel.load(Ordering::Relaxed),
            "Operation cancelled."
        );
        Ok(Self {
            current,
            previous: ma_update::previous()?,
            // An unreadable preference must never prevent local use.
            mode: ma_update::update_mode().ok(),
        })
    }
}

enum Outcome {
    Local(Local),
    Checked(Box<Plan>),
    Selected(PathBuf),
    Skip,
    Notice(String),
}

struct Job {
    title: &'static str,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    result: mpsc::Receiver<Result<Outcome>>,
}

impl Job {
    fn start(
        title: &'static str,
        run: impl FnOnce(&Control<'_>) -> Result<Outcome> + Send + 'static,
    ) -> Result<Self> {
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let stop = cancel.clone();
        let state = progress.clone();
        std::thread::Builder::new().spawn(move || {
            let result = run(&Control {
                cancel: &stop,
                progress: &|done, total| {
                    *state.lock().unwrap() = (done, total);
                },
            });
            let _ = tx.send(result);
        })?;
        Ok(Self {
            title,
            cancel,
            progress,
            result,
        })
    }

    fn poll(&self, ctx: &egui::Context) -> Option<Result<Outcome>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(anyhow::anyhow!(
                "MA Client operation stopped unexpectedly."
            ))),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                None
            }
        }
    }

    fn draw(&self, ui: &mut Ui) {
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.cancel.store(true, Ordering::Relaxed);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(self.title);
            if self.cancel.load(Ordering::Relaxed) {
                ui.label("Cancelling…");
            } else if ui.button("Cancel").clicked() {
                self.cancel.store(true, Ordering::Relaxed);
            }
        });
        let (done, total) = *self.progress.lock().unwrap();
        if total > 0 {
            ui.add(
                egui::ProgressBar::new(done as f32 / total as f32).text(format!(
                    "{:.1} / {:.1} MiB",
                    done as f64 / 1048576.,
                    total as f64 / 1048576.
                )),
            );
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// A startup check is disposable. Only the idle Play screen can
/// promote a completed check to an install. Never switch the user's client.
pub(super) struct Auto {
    job: Job,
    pub(super) installing: bool,
}

impl Auto {
    pub(super) fn start() -> Option<Self> {
        if !ma_update::signed_updates_available() {
            return None;
        }
        let job = Job::start("Checking for MA Client updates…", |control| {
            let mode = ma_update::update_mode()?;
            if mode == UpdateMode::Manual || ma_update::current(control)?.is_none() {
                return Ok(Outcome::Skip);
            }
            let plan = ma_update::check(control)?;
            if !plan.can_auto_update() || ma_update::update_mode()? != mode {
                return Ok(Outcome::Skip);
            }
            Ok(match mode {
                UpdateMode::Manual => Outcome::Skip,
                UpdateMode::Notify => Outcome::Notice(plan.release().to_owned()),
                UpdateMode::Automatic => Outcome::Checked(Box::new(plan)),
            })
        })
        .ok()?;
        Some(Self {
            job,
            installing: false,
        })
    }

    /// Consume the worker when complete or when Play becomes busy.
    pub(super) fn finished(
        &mut self,
        ctx: &egui::Context,
        idle: bool,
        selected: Option<&mut Option<PathBuf>>,
        message: &mut Option<String>,
    ) -> bool {
        if !self.installing && !idle {
            return true;
        }
        let Some(result) = self.job.poll(ctx) else {
            return false;
        };
        if let Ok(Outcome::Notice(version)) = &result {
            let text = format!(
                "MA Client {version} is available. Open MA Client and check for updates to review it."
            );
            match message {
                Some(current) => current.push_str(&format!("\n{text}")),
                None => *message = Some(text),
            }
        }
        if let Ok(Outcome::Selected(path)) = &result
            && let Some(current) = selected
        {
            *current = Some(path.clone());
        }
        if let Ok(Outcome::Checked(plan)) = result
            && !plan.is_current()
            && plan.can_auto_update()
            && let Ok(job) = Job::start("Updating MA Client…", move |control| {
                ma_update::install_automatic(&plan, control).map(Outcome::Selected)
            })
        {
            self.installing = true;
            self.job = job;
            return false;
        }
        true
    }

    pub(super) fn draw(&self, ui: &mut Ui) {
        if self.installing {
            self.job.draw(ui);
        }
    }
}

#[derive(Clone, Copy)]
enum Review {
    Install,
    Rollback,
}

#[derive(Default)]
pub(super) struct Dialog {
    local: Option<Local>,
    plan: Option<Box<Plan>>,
    review: Option<Review>,
    job: Option<Job>,
    error: Option<String>,
}

pub(super) enum Action {
    Stay,
    Close,
    Select(PathBuf, bool),
}

impl Dialog {
    pub(super) fn open() -> Self {
        let mut dialog = Self::default();
        dialog.start(Job::start("Verifying installed MA Client…", |control| {
            Local::read(control).map(Outcome::Local)
        }));
        dialog
    }

    fn start(&mut self, result: Result<Job>) {
        self.error = None;
        match result {
            Ok(job) => self.job = Some(job),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn answer(&mut self, approved: bool) {
        let Some(review) = self.review.take() else {
            return;
        };
        if !approved {
            return;
        }
        match review {
            Review::Install => {
                if let Some(plan) = self.plan.take()
                    && !plan.is_current()
                {
                    self.start(Job::start("Installing MA Client…", move |control| {
                        ma_update::install(&plan, control).map(Outcome::Selected)
                    }));
                }
            }
            Review::Rollback => {
                self.plan = None;
                let Some(expected) = self.local.as_ref().and_then(|l| l.previous.clone()) else {
                    return;
                };
                self.start(Job::start(
                    "Restoring previous MA Client…",
                    move |control| {
                        ensure!(
                            ma_update::previous()?.as_ref() == Some(&expected),
                            "The previous release changed. Reopen MA Client to review it again."
                        );
                        ma_update::rollback(control).map(Outcome::Selected)
                    },
                ));
            }
        }
    }

    fn confirm(&mut self, ctx: &egui::Context, review: Review) {
        let choice = match review {
            Review::Install => confirmation(ctx, "Install MA Client", |ui| {
                let Some(plan) = &self.plan else { return };
                ui.heading(format!("Install MA Client {}?", plan.release()));
                ui.label(format!(
                    "Download and verify {:.1} MiB from GitHub.",
                    plan.size() as f64 / 1048576.
                ));
                if !plan.notes().is_empty() {
                    ui.label(plan.notes());
                }
                ui.colored_label(
                    MUTED,
                    "Installation selects this client. Only Launch EQ starts the game.",
                );
            }),
            Review::Rollback => confirmation(ctx, "Restore previous version", |ui| {
                ui.heading("Roll back MA Client?");
                if let Some(previous) = self.local.as_ref().and_then(|l| l.previous.as_ref()) {
                    ui.label(format!(
                        "Verify and select version {}. Automatic updates will be turned off.",
                        previous.release
                    ));
                }
            }),
        };
        if let Some(yes) = choice {
            self.answer(yes);
            ctx.request_repaint();
        }
    }

    fn choices(&mut self, ui: &mut Ui) -> Action {
        if back_link(ui, true, true) {
            return Action::Close;
        }
        ui.heading("MA Client");
        let configured = ma_update::configured();
        if let Some(local) = &self.local
            && !matches!(local.current, Ok(None))
        {
            match &local.current {
                Ok(Some((asset, path))) => {
                    ui.colored_label(MINT, format!("Installed  ·  {} verified", asset.release));
                    super::Session::path_line(ui, path);
                }
                Err(error) => {
                    ui.colored_label(GOLD, format!("Installed MA Client unavailable. {error:#}"));
                }
                Ok(None) => {}
            }
            let mut selected = None;
            ui.horizontal_wrapped(|ui| {
                if let Ok(Some((_, path))) = &local.current
                    && primary(ui, "Use installed version", true)
                {
                    selected = Some(path.clone());
                }
                if let Some(previous) = &local.previous
                    && ui
                        .button(format!("Roll back to {}", previous.release))
                        .clicked()
                {
                    self.review = Some(Review::Rollback);
                }
            });
            if let Some(path) = selected {
                return Action::Select(path, true);
            }
        }
        if let Some(local) = &mut self.local
            && matches!(local.current, Ok(Some(_)))
        {
            if let Some(mut mode) = local.mode {
                let signed = ma_update::signed_updates_available();
                if signed || mode != UpdateMode::Manual {
                    ui.label("Signed updates on startup");
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut mode, UpdateMode::Manual, "Manual checks only");
                        ui.add_enabled_ui(signed, |ui| {
                            ui.radio_value(&mut mode, UpdateMode::Notify, "Notify only");
                            ui.radio_value(
                                &mut mode,
                                UpdateMode::Automatic,
                                "Install automatically",
                            );
                        });
                    });
                    if Some(mode) != local.mode {
                        match ma_update::set_update_mode(mode) {
                            Ok(()) => {
                                local.mode = Some(mode);
                                self.error = None;
                            }
                            Err(error) => self.error = Some(format!("{error:#}")),
                        }
                    }
                }
            } else {
                ui.colored_label(GOLD, "Could not read automatic update preferences.");
            }
            ui.separator();
        }
        if configured {
            let check = if self
                .local
                .as_ref()
                .is_some_and(|local| matches!(local.current, Ok(Some(_))))
            {
                "Check for updates"
            } else {
                "Check available download"
            };
            if ui.button(check).clicked() {
                self.plan = None;
                self.start(Job::start("Checking MA Client releases…", |control| {
                    Ok(Outcome::Checked(Box::new(ma_update::check(control)?)))
                }));
            }
            if let Some(plan) = &self.plan {
                if plan.is_current() {
                    ui.colored_label(MINT, format!("Version {} is current.", plan.release()));
                } else if primary(ui, &format!("Review version {}", plan.release()), true) {
                    self.review = Some(Review::Install);
                }
            }
        } else {
            ui.colored_label(MUTED, "Managed downloads are unavailable in this build.");
        }
        if let Some(error) = &self.error {
            ui.colored_label(GOLD, error);
        }
        ui.separator();
        if ui.button("Choose a local executable").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .set_title("Choose a trusted MA Client executable")
                .pick_file()
        {
            return Action::Select(path, false);
        }
        ui.colored_label(
            MUTED,
            "Choose only a client you trust. Local files stay outside automatic updates.",
        );
        Action::Stay
    }

    pub(super) fn draw(&mut self, ctx: &egui::Context) -> Action {
        if let Some(review) = self.review {
            self.confirm(ctx, review);
            return Action::Stay;
        }
        if let Some(job) = &self.job
            && let Some(result) = job.poll(ctx)
        {
            let cancelled = job.cancel.load(Ordering::Relaxed);
            self.job = None;
            match result {
                Ok(Outcome::Local(local)) => self.local = Some(local),
                Ok(Outcome::Checked(plan)) => self.plan = Some(plan),
                Ok(Outcome::Selected(path)) => return Action::Select(path, true),
                Ok(Outcome::Skip | Outcome::Notice(_)) => (),
                Err(_) if cancelled => self.error = Some("Operation cancelled.".into()),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        let modal = egui::Modal::new(egui::Id::new("ma-client")).show(ctx, |ui| {
            ui.set_width(440.);
            if let Some(job) = &self.job {
                job.draw(ui);
                return Action::Stay;
            }
            // The preceding progress view can be only a few lines tall.
            // Recompute the available viewport before shrinking to content.
            let available = (ctx.content_rect().height() - 80.).max(120.);
            egui::ScrollArea::vertical()
                .min_scrolled_height(available)
                .max_height(available)
                .show(ui, |ui| self.choices(ui))
                .inner
        });
        if self.job.is_some() || self.review.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if modal.should_close() {
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Relaxed);
                return Action::Stay;
            }
            return Action::Close;
        }
        modal.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;

    fn asset(release: &str) -> Asset {
        Asset {
            release: release.into(),
            size: 10,
            sha256: "0".repeat(64),
            target: "synthetic".into(),
        }
    }

    fn local_dialog() -> Dialog {
        Dialog {
            local: Some(Local {
                current: Ok(Some((asset("1.0.1"), "synthetic-client.exe".into()))),
                previous: Some(asset("1.0.0")),
                mode: Some(UpdateMode::Manual),
            }),
            ..Default::default()
        }
    }

    fn frame(s: &mut Session, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(585., 450.),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                assert_eq!(
                    s.draw(ui, "Not checked", false, None, None),
                    crate::session::Action::Stay
                );
            },
        );
        out.textures_delta.clear();
        out
    }

    fn click(output: &egui::FullOutput, label: &str) -> Vec<egui::Event> {
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("visible action");
        let mut events = vec![egui::Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }));
        events
    }

    #[test]
    fn short_progress_view_does_not_clip_the_client_actions() {
        let mut s = Session {
            ma_dialog: Some(local_dialog()),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::view::theme(&ctx);
        let (_tx, result) = mpsc::channel();
        s.ma_dialog.as_mut().unwrap().job = Some(Job {
            title: "Checking",
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new((0, 0))),
            result,
        });
        for _ in 0..4 {
            frame(&mut s, &ctx, vec![]);
        }
        s.ma_dialog.as_mut().unwrap().job = None;
        for _ in 0..4 {
            frame(&mut s, &ctx, vec![]);
        }
        let output = frame(&mut s, &ctx, vec![]);
        for label in ["Use installed version", "Choose a local executable"] {
            assert!(
                output.shapes.iter().any(|shape| matches!(
                    &shape.shape, egui::Shape::Text(t) if t.galley.text() == label
                    && shape.clip_rect.contains_rect(t.visual_bounding_rect())
                )),
                "Clipped {label}"
            );
        }
    }

    #[test]
    fn selecting_installed_copy_uses_p99_without_launching_or_confirming_sso() {
        let mut s = Session {
            ma_dialog: Some(local_dialog()),
            offline: true,
            ready: true,
            ..Default::default()
        };
        assert!(s.launch_game().is_err());
        let ctx = egui::Context::default();
        crate::view::theme(&ctx);
        frame(&mut s, &ctx, vec![]);
        let output = frame(&mut s, &ctx, vec![]);
        frame(&mut s, &ctx, click(&output, "Use installed version"));
        assert!(s.ma_dialog.is_none());
        assert_eq!(s.native, Some("synthetic-client.exe".into()));
        assert!(!s.offline && !s.ready && !s.active() && s.proxy_child.is_none());
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    fn missing_or_corrupt_current_allows_only_reviewed_recovery() -> Result<()> {
        use eq_install::ma_store;
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let control = Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        };
        let previous = Asset {
            release: "1.0.0".into(),
            target: ma_store::host_target()?.into(),
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        let next = Asset {
            release: "1.0.1".into(),
            ..previous.clone()
        };
        let old = ma_store::install(root, &previous, &b"abc"[..], &control)?;
        let active = ma_store::install(root, &next, &b"abc"[..], &control)?;
        for missing in [false, true] {
            if missing {
                std::fs::remove_file(&active)?;
            } else {
                std::fs::write(&active, b"bad")?;
            }
            let current = ma_store::current(root, &control);
            assert!(current.is_err());
            let mut s = Session {
                ma_dialog: Some(Dialog {
                    local: Some(Local {
                        current,
                        previous: Some(previous.clone()),
                        mode: Some(UpdateMode::Manual),
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let ctx = egui::Context::default();
            crate::view::theme(&ctx);
            frame(&mut s, &ctx, vec![]);
            let output = frame(&mut s, &ctx, vec![]);
            assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.text() == "Use installed version"
            )));
            frame(&mut s, &ctx, click(&output, "Roll back to 1.0.0"));
            let dialog = s.ma_dialog.as_mut().unwrap();
            assert!(matches!(dialog.review, Some(Review::Rollback)));
            dialog.answer(false);
            assert!(dialog.job.is_none() && s.native.is_none());
            assert!(ma_store::current(root, &control).is_err());
        }
        assert_eq!(ma_store::rollback(root, &control)?, old);
        Ok(())
    }

    #[test]
    fn declining_rollback_keeps_the_verified_copy_and_starts_no_work() {
        let mut dialog = local_dialog();
        dialog.review = Some(Review::Rollback);
        dialog.answer(false);
        assert!(dialog.job.is_none() && dialog.review.is_none());
        assert_eq!(
            dialog.local.unwrap().current.unwrap().unwrap().0.release,
            "1.0.1"
        );
    }

    #[test]
    fn worker_reports_progress_and_honors_cancellation() -> Result<()> {
        let (tx, rx) = mpsc::channel();
        let job = Job::start("test", move |control| {
            (control.progress)(128, 1024);
            tx.send(())?;
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            while !control.cancel.load(Ordering::Relaxed) {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "Cancellation timed out"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(Outcome::Skip)
        })?;
        rx.recv_timeout(Duration::from_secs(2))?;
        assert_eq!(*job.progress.lock().unwrap(), (128, 1024));
        job.cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            job.result.recv_timeout(Duration::from_secs(2))??,
            Outcome::Skip
        ));
        Ok(())
    }

    #[test]
    fn notification_keeps_installed_selection_and_never_starts_work() -> Result<()> {
        let mut s = Session {
            managed_client: true,
            native: Some("installed.exe".into()),
            message: Some("Earlier notice".into()),
            automatic: Some(Auto {
                job: Job::start("test", |_| Ok(Outcome::Notice("1.2.3".into())))?,
                installing: false,
            }),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while s.automatic.is_some() {
            frame(&mut s, &ctx, vec![]);
            assert!(std::time::Instant::now() < deadline);
            assert!(!s.installing_client() && !s.active());
        }
        assert_eq!(s.native, Some("installed.exe".into()));
        let message = s.message.unwrap();
        assert!(message.contains("Earlier notice") && message.contains("1.2.3"));
        Ok(())
    }

    #[test]
    fn busy_session_discards_pending_check_and_blocks_launch_during_install() -> Result<()> {
        let job = Job::start("test", |_| Ok(Outcome::Skip))?;
        let cancelled = job.cancel.clone();
        let mut s = Session {
            automatic: Some(Auto {
                job,
                installing: false,
            }),
            handoff: true,
            ..Default::default()
        };
        frame(&mut s, &egui::Context::default(), vec![]);
        assert!(s.automatic.is_none() && cancelled.load(Ordering::Relaxed));
        s.handoff = false;
        s.automatic = Some(Auto {
            job: Job::start("test", |_| Ok(Outcome::Skip))?,
            installing: true,
        });
        assert!(s.launch_game().unwrap_err().to_string().contains("Finish"));
        assert!(!s.active());
        Ok(())
    }
}
