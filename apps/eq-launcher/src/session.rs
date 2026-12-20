//! Explicit Play and standalone proxy handoff. No credentials or automatic login.
use crate::{
    proxy_setup::{Job, Setup},
    view::*,
};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::play::choice::Choice;
use eq_install::{play, sso};
use std::{
    path::{Path, PathBuf},
    process::Child,
    time::Duration,
};

mod ma_client;
mod remembered;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Stay,
    Seeding,
    Files,
    Verify,
    Change,
    Install,
}

enum Review {
    Settings(sso::Executable),
    Background(sso::Settings),
}

#[derive(Default)]
pub struct Session {
    pub visible: bool,
    root: PathBuf,
    updates: crate::server_files::Updates,
    updating: bool,
    native: Option<PathBuf>,
    client_file: Option<PathBuf>,
    restoring: Option<remembered::Load>,
    managed_client: bool,
    manual_saved: bool,
    ma_dialog: Option<ma_client::Dialog>,
    automatic: Option<ma_client::Auto>,
    offline: bool,
    use_sso: bool,
    proxy: Option<PathBuf>,
    detected: Option<sso::Instance>,
    confirmed: Option<(sso::Settings, sso::Instance)>,
    setup: Option<Setup>,
    managed: Option<Job>,
    custom_proxy: bool,
    proxy_dialog: bool,
    proxy_error: Option<String>,
    review: Option<Review>,
    proxy_child: Option<Child>,
    game: Option<Child>,
    handoff: bool,
    ready: bool,
    message: Option<String>,
}

impl Session {
    pub fn start_auto_update(&mut self) {
        if self.visible && !self.active() && (self.native.is_none() || self.managed_client) {
            self.automatic = ma_client::Auto::start();
        }
    }

    pub(super) fn can_refresh_inventory(&self) -> bool {
        !self.updating
            && !self.installing_client()
            && self.ma_dialog.is_none()
            && self.review.is_none()
            && self.setup.is_none()
            && !self.proxy_dialog
    }

    fn installing_client(&self) -> bool {
        self.automatic.as_ref().is_some_and(|task| task.installing)
    }

    fn select_client(&mut self, path: PathBuf) {
        self.native = Some(path);
        self.offline = false;
        self.ready = false;
        self.message = None;
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn show(&mut self, root: &Path) {
        self.enter(root);
        self.updates.open(&self.root);
    }

    /// Restore a remembered installation without contacting the update site.
    pub fn resume(&mut self, root: &Path) {
        self.enter(root);
        self.updates.resume(&self.root);
    }

    fn enter(&mut self, root: &Path) {
        if self.root != root {
            *self = Self {
                root: root.to_owned(),
                ..Default::default()
            };
        }
        self.updating = false;
        self.visible = true;
        self.ready = false;
    }

    pub fn take_inventory_change(&mut self) -> bool {
        std::mem::take(&mut self.updates.changed)
    }

    pub fn active(&self) -> bool {
        self.game.is_some() || self.handoff
    }

    fn inspect(&self) -> Result<sso::Settings> {
        let exe = self
            .proxy
            .as_deref()
            .context("Select or install the proxy first.")?;
        let settings = sso::inspect(exe, &self.root)?;
        settings.check_sso()?;
        Ok(settings)
    }

    /// Only the user can verify tray readiness or whether startup already
    /// launched EQ. Bind that confirmation to the exact settings and listener.
    fn confirm_ready(&mut self) -> Result<()> {
        self.ready = false;
        self.confirmed = None;
        ensure!(!self.active(), "Check the existing game first.");
        let settings = self.inspect()?;
        let instance = settings.instance()?;
        self.confirmed = Some((settings, instance));
        self.ready = true;
        self.message = None;
        Ok(())
    }

    fn preview_game(&self) -> Result<(play::Plan, Option<sso::Settings>)> {
        self.check_remembered_client()?;
        ensure!(!self.active(), "A game launch is already active.");
        let settings = if self.use_sso {
            ensure!(!self.offline, "Turn off offline mode to use SSO.");
            ensure!(
                self.ready,
                "Confirm that the proxy is ready for this installation first."
            );
            let settings = self.inspect()?;
            if self.native.is_none() {
                sso::check_route(self.proxy.as_deref().context("Select proxy")?, &self.root)?;
            }
            Some(settings)
        } else {
            None
        };
        let plan = if let Some(client) = &self.native {
            let mode = if let Some(settings) = &settings {
                play::NativeMode::Proxy(settings.local_endpoint()?)
            } else if self.offline {
                play::NativeMode::Offline
            } else {
                play::NativeMode::P99
            };
            play::preview_native(&self.root, client, mode)?
        } else {
            play::preview(&self.root, None)?
        };
        Ok((plan, settings))
    }

    fn launch_game(&mut self) -> Result<()> {
        ensure!(
            !self.proxy_dialog
                && self.review.is_none()
                && !self.updating
                && self.ma_dialog.is_none()
                && !self.installing_client(),
            "Finish the current setup first."
        );
        let (plan, expected) = self.preview_game()?;
        self.start_game(plan, expected)
    }

    fn start_game(&mut self, plan: play::Plan, expected: Option<sso::Settings>) -> Result<()> {
        ensure!(!self.active(), "A game launch is already active.");
        ensure!(
            self.use_sso == expected.is_some(),
            "Review the changed SSO selection."
        );
        if let Some(settings) = expected {
            let confirmed = self.confirmed.take();
            ensure!(
                std::mem::take(&mut self.ready)
                    && settings == self.inspect()?
                    && confirmed.as_ref().is_some_and(|(s, _)| s == &settings),
                "Proxy settings changed. Confirm readiness again."
            );
            if plan.native_mode().is_none() {
                sso::check_route(self.proxy.as_deref().context("Select proxy")?, &self.root)?;
            }
            ensure!(
                confirmed.as_ref().map(|(_, instance)| instance) == Some(&settings.instance()?),
                "The proxy restarted. Confirm readiness again."
            );
        }
        self.ready = false;
        eq_install::titanium::profile::check_launch(plan.root(), plan.native_mode(), self.use_sso)?;
        self.game = Some(play::launch(&plan)?);
        self.message = Some("Game started. You can leave the launcher open.".into());
        Ok(())
    }

    fn preview_background(&self) -> Result<Review> {
        ensure!(
            !self.active() && self.proxy_child.is_none(),
            "Check the existing proxy window."
        );
        let settings = self.inspect()?;
        settings.check_stopped()?;
        ensure!(
            !settings.launch_startup || self.native.is_none(),
            "The proxy is configured to launch the Titanium Client. Start it separately or change the setting in the proxy before using the MA Client."
        );
        Ok(Review::Background(settings))
    }

    fn answer(&mut self, yes: bool) -> Result<()> {
        let Some(review) = self.review.take() else {
            return Ok(());
        };
        if !yes {
            return Ok(());
        }
        ensure!(!self.active(), "Check the existing game first.");
        match review {
            Review::Settings(exe) => {
                let mut child = sso::open_settings(&exe)?;
                self.handoff = true;
                if self.proxy_child.is_none() {
                    self.proxy_child = Some(child);
                } else {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
                self.ready = false;
                self.message=Some("Finish setup in the proxy. Check whether it already launched EQ before continuing.".into());
            }
            Review::Background(settings) => {
                ensure!(
                    self.proxy_child.is_none()
                        && (!settings.launch_startup || self.native.is_none()),
                    "Review proxy launch settings again."
                );
                let exe = self.proxy.as_deref().context("Select the proxy first.")?;
                self.ready = false;
                let child = sso::start_background(exe, &self.root, &settings)?;
                self.handoff = settings.launch_startup;
                self.proxy_child = Some(child);
                self.message=Some(if self.handoff {
                    "The proxy handles this game launch. Check its window if the game does not appear."
                }else{"Check that SSO is ready in the tray before starting the game."}.into());
            }
        }
        Ok(())
    }

    fn poll(&mut self, ctx: &egui::Context) {
        for (child, game) in [(&mut self.game, true), (&mut self.proxy_child, false)] {
            let Some(running) = child else { continue };
            match running.try_wait() {
                Ok(None) => ctx.request_repaint_after(Duration::from_millis(700)),
                Ok(Some(status)) => {
                    *child = None;
                    if game {
                        self.message = Some(format!("The game exited ({status})."));
                    } else {
                        self.ready = false;
                        self.message=Some("The proxy process exited or handed off to another instance. Check the tray before continuing.".into());
                    }
                }
                Err(err) => self.message = Some(format!("Check the running application. {err}")),
            }
        }
    }

    fn ask(&mut self, result: Result<Review>) {
        self.message = None;
        match result {
            Ok(review) => self.review = Some(review),
            Err(e) => self.message = Some(format!("{e:#}")),
        }
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let Some(review) = &self.review else { return };
        let action = match review {
            Review::Settings(_) => "Open proxy",
            Review::Background(s) if s.launch_startup => "Start proxy and EQ",
            Review::Background(_) => "Start in tray",
        };
        let answer = confirmation(ctx, action, |ui| {
            ui.heading(action);
            ui.label("Only run programs from a source you trust.");
            match review {
                Review::Settings(exe) => {
                    ui.label(exe.path().display().to_string());
                    ui.colored_label(GOLD,"The proxy may set up WebView2, update its settings and eqhost.txt, or launch its configured game automatically.");
                }
                Review::Background(s) => {
                    if let Some(exe) = &self.proxy {
                        ui.label(exe.display().to_string());
                    }
                    ui.label("Start only if the proxy is stopped. It manages login routing and may update eqhost.txt.");
                    if s.launch_startup {
                        ui.colored_label(GOLD,"The proxy will also attempt to start the Titanium Client. The launcher will leave Play to the proxy.");
                        if s.launch_admin {
                            ui.label("The proxy may request administrator access for EQ.");
                        }
                    }
                }
            }
            ui.strong("Selected installation");
            ui.label(self.root.display().to_string());
        });
        if let Some(yes) = answer
            && let Err(e) = self.answer(yes)
        {
            self.message = Some(format!("{e:#}"));
        }
    }

    fn path_line(ui: &mut Ui, path: &Path) {
        let text = path.display().to_string();
        ui.add(egui::Label::new(egui::RichText::new(&text).color(MUTED)).truncate())
            .on_hover_text(text);
    }

    fn client_ui(&mut self, ui: &mut Ui) {
        field(ui, "Game client", |ui| {
            ui.horizontal_wrapped(|ui| {
                if choice(ui, self.native.is_none(), TITANIUM_CLIENT).clicked() {
                    self.native = None;
                    self.remember(Choice::Original);
                    self.offline = false;
                    self.ready = false;
                }
                if choice(ui, self.native.is_some(), MA_CLIENT).clicked() {
                    self.automatic = None;
                    self.ma_dialog = Some(ma_client::Dialog::open());
                }
            });
            if let Some(path) = &self.native {
                Self::path_line(ui, path);
            }
        });
        if self.native.is_some() {
            field(ui, "Start in", |ui| {
                ui.horizontal_wrapped(|ui| {
                    if choice(ui, !self.offline, "Project 1999").clicked() {
                        self.offline = false;
                    }
                    if choice(ui, self.offline, "Offline viewer").clicked() {
                        self.offline = true;
                        self.use_sso = false;
                        self.ready = false;
                    }
                })
            });
        }
    }

    fn enable_proxy(&mut self, managed: impl FnOnce(PathBuf) -> Result<Job>) {
        self.ready = false;
        self.confirmed = None;
        self.detected = None;
        self.proxy_error = None;
        self.proxy_dialog = true;
        if !self.custom_proxy {
            self.proxy = None;
            match sso::running() {
                Ok(Some(instance)) => {
                    // Require the player to recognize a discovered executable.
                    // Never start or inspect its settings on discovery alone.
                    self.detected = Some(instance);
                    return;
                }
                Ok(None) => {}
                Err(e) => return self.proxy_failed(e),
            }
            match managed(self.root.clone()) {
                Ok(job) => self.managed = Some(job),
                Err(err) => self.proxy_failed(err),
            }
        }
    }

    fn proxy_failed(&mut self, err: anyhow::Error) {
        self.ready = false;
        self.proxy_error = Some(format!("{err:#}"));
    }

    fn choose_existing(&mut self, path: PathBuf) -> Result<()> {
        let exe = sso::validate(&path)?;
        self.proxy = Some(exe.path().to_owned());
        self.custom_proxy = true;
        self.detected = None;
        self.confirmed = None;
        self.ready = false;
        self.proxy_error = None;
        self.message = None;
        Ok(())
    }

    fn browse_proxy(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Choose P99 Login Proxy")
            .pick_file()
        {
            self.use_sso = true;
            self.proxy_dialog = true;
            if let Err(err) = self.choose_existing(path) {
                self.proxy_failed(err);
            }
        }
    }

    fn proxy_ui(&mut self, ui: &mut Ui) {
        field(ui, "Single sign-on", |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.offline,
                    egui::Checkbox::new(&mut self.use_sso, "Use P99 Login Proxy"))
                    .on_hover_text("Checks for a running proxy first. Otherwise verifies or downloads v2.0.1 from GitHub.")
                    .on_disabled_hover_text("Unavailable offline")
                    .changed()
                {
                    self.ready = false;
                    if self.use_sso {
                        self.enable_proxy(Job::managed);
                    }
                }
                if self.use_sso {
                    ui.add_space(8.);
                    if ui.link("Proxy settings")
                        .on_hover_text("Configure the proxy or confirm it’s ready before launching EQ.")
                        .clicked()
                    {
                        self.proxy_dialog = true;
                    }
                }
            });
        });
    }

    fn proxy_controls(&mut self, ctx: &egui::Context) {
        if !self.proxy_dialog {
            return;
        }
        if let Some(result) = self.managed.as_ref().and_then(Job::poll) {
            self.managed = None;
            match result {
                Ok(exe) => self.proxy = Some(exe),
                Err(err) => self.proxy_failed(err),
            }
        }
        let mut attempted = false;
        let modal = egui::Modal::new(egui::Id::new("proxy-controls")).show(ctx, |ui| {
            ui.set_width(430.);
            ui.spacing_mut().item_spacing.y = 10.;
            if self.managed.is_none() && back_link(ui, true, true) {
                ui.close();
                return;
            }
            ui.heading("P99 Login Proxy");
            if let Some(job) = &self.managed {
                job.draw(ui);
                return;
            }
            if let Some(error) = &self.proxy_error {
                ui.colored_label(GOLD, error);
                ui.label("Use the proxy directly or choose a trusted copy below.");
            } else if let Some(instance) = &self.detected {
                ui.label("A proxy is running. Only use it if you recognize this installation.");
                let path = instance.path().to_owned();
                Self::path_line(ui, &path);
                if ui.button("Use running proxy").clicked()
                    && let Err(err) = self.choose_existing(path) {
                    self.proxy_failed(err);
                }
            } else if let Some(exe) = self.proxy.clone() {
                Self::path_line(ui, &exe);
                ui.label("Set this EQ folder as primary and configure SSO in the proxy. If it’s already running, check the tray.");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Open proxy settings").clicked() {
                        attempted = true;
                        self.ask(sso::validate(&exe).map(Review::Settings));
                    }
                    if ui.add_enabled(self.proxy_child.is_none() && !self.ready,
                        egui::Button::new("Start proxy in tray")).clicked() {
                        attempted = true;
                        self.ask(self.preview_background());
                    }
                });
                if ui.checkbox(&mut self.ready, "The proxy is ready and hasn’t started EQ.").changed() {
                    self.confirmed = None;
                    if self.ready && let Err(e) = self.confirm_ready() {
                        self.message = Some(format!("{e:#}"));
                    }
                }
                if let Some(message) = &self.message {
                    ui.colored_label(GOLD, message);
                }
            }
            if ui.link("Choose existing proxy").clicked() {
                self.browse_proxy();
            }
        });
        if self.managed.is_none() && (modal.should_close() || attempted) {
            self.proxy_dialog = false;
        }
    }

    fn launch_ui(&mut self, ui: &mut Ui) {
        let can_launch = self.ma_dialog.is_none() && (!self.use_sso || self.ready);
        ui.add_space(4.);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, "Launch EQ", can_launch)
                    && let Err(error) = self.launch_game()
                {
                    self.message = Some(format!("{error:#}"));
                }
            });
        });
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        health: &str,
        can_verify: bool,
        seeding: Option<&str>,
        release: Option<&eq_install::manifest::P99Release>,
    ) -> Action {
        self.poll(ui.ctx());
        if self.loading_choice(ui) {
            return Action::Stay;
        }
        ui.spacing_mut().item_spacing.y = 11.;
        let idle = !self.active()
            && self.review.is_none()
            && self.setup.is_none()
            && !self.proxy_dialog
            && !self.updating
            && self.ma_dialog.is_none()
            && (self.native.is_none() || self.managed_client);
        if let Some(task) = &mut self.automatic
            && task.finished(
                ui.ctx(),
                idle,
                self.managed_client.then_some(&mut self.native),
                &mut self.message,
            )
        {
            self.automatic = None;
        }
        let enabled = self.review.is_none()
            && !self.active()
            && self.ma_dialog.is_none()
            && !self.installing_client();
        let can_navigate = enabled && !self.updating && !self.proxy_dialog;
        let mut back = false;
        let mut action = Action::Stay;
        if let Some(setup) = &self.setup {
            back = back_link(ui, true, can_navigate && !setup.busy());
            ui.heading("Proxy setup");
        } else {
            ui.horizontal(|ui| {
                ui.heading("Play EverQuest");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_share = seeding.is_some() && (can_navigate || self.active());
                    more_menu(ui, can_navigate || can_share, |ui| {
                        if can_navigate && ui.button("Files & packs").clicked() {
                            action = Action::Files;
                            ui.close();
                        }
                        if let Some(status) = seeding
                            && ui.button("Seeding").on_hover_text(status).clicked()
                        {
                            action = Action::Seeding;
                            ui.close();
                        }
                        if !can_navigate {
                            return;
                        }
                        if ui
                            .add_enabled(!self.offline, egui::Button::new("Choose existing proxy"))
                            .clicked()
                        {
                            self.browse_proxy();
                            ui.close();
                        }
                        if ui
                            .add_enabled(!self.offline, egui::Button::new("Advanced proxy setup"))
                            .clicked()
                        {
                            self.setup = Some(Setup::default());
                            ui.close();
                        }
                        if ui.button("Change game folder").clicked() {
                            action = Action::Change;
                            ui.close();
                        }
                        if ui.button("Install another copy").clicked() {
                            action = Action::Install;
                            ui.close();
                        }
                    });
                });
            });
        }
        Self::path_line(ui, &self.root);
        if let Some(setup) = &mut self.setup {
            if let Some(exe) = setup.draw(ui, &self.root) {
                self.proxy = Some(exe);
                self.ready = false;
                self.use_sso = true;
                self.custom_proxy = true;
                self.proxy_error = None;
                self.proxy_dialog = true;
                self.message = None;
                self.setup = None;
            } else if back && !setup.busy() {
                self.setup = None;
            }
            return Action::Stay;
        }
        form_card(ui, |ui| {
            field(ui, "Installation health", |ui| {
                ui.horizontal(|ui| {
                    let label = if can_verify {
                        "Verify files"
                    } else {
                        "Manage files"
                    };
                    if ui
                        .add_enabled(can_navigate, egui::Button::new(label))
                        .clicked()
                    {
                        action = if can_verify {
                            Action::Verify
                        } else {
                            Action::Files
                        };
                    }
                    ui.add(egui::Label::new(egui::RichText::new(health).color(MUTED)).truncate())
                        .on_hover_text(health);
                })
            });
        });
        // The header reflects the last frame. Check this frame's exclusive
        // update state before navigating or enabling launch controls.
        self.updating = enabled
            && self.updates.visible()
            && ui
                .add_enabled_ui(!self.proxy_dialog, |ui| {
                    self.updates
                        .draw(ui, &self.root, self.proxy_child.is_none(), release)
                })
                .inner;
        if self.updating {
            self.ready = false;
            return Action::Stay;
        }
        if action == Action::Seeding || (can_navigate && action != Action::Stay) {
            return action;
        }
        ui.add_enabled_ui(enabled && !self.proxy_dialog, |ui| {
            form_card(ui, |ui| self.client_ui(ui));
            form_card(ui, |ui| self.proxy_ui(ui));
            if self.setup.is_none() && !self.active() && self.review.is_none() {
                self.launch_ui(ui);
            }
        });
        if let Some(task) = &self.automatic {
            task.draw(ui);
        }
        if let Some(msg) = &self.message {
            ui.colored_label(GOLD, msg);
        }
        if self.handoff && ui.button("Continue • EQ is closed").clicked() {
            self.handoff = false;
            self.ready = false;
            self.message = None;
        }
        if let Some(dialog) = &mut self.ma_dialog {
            match dialog.draw(ui.ctx()) {
                ma_client::Action::Close => self.ma_dialog = None,
                ma_client::Action::Select(path, managed) => {
                    self.ma_dialog = None;
                    self.select_client(path.clone());
                    self.remember(if managed {
                        Choice::Managed
                    } else {
                        Choice::Manual(path)
                    });
                }
                ma_client::Action::Stay => (),
            }
        } else if self.proxy_dialog {
            self.proxy_controls(ui.ctx());
        } else {
            self.confirm(ui.ctx());
        }
        Action::Stay
    }
}
