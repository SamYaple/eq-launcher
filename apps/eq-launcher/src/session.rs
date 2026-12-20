//! Explicit Play and standalone proxy handoff. No credentials or automatic login.
use crate::{proxy_setup::Setup, view::*};
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{play, sso};
use std::{
    path::{Path, PathBuf},
    process::Child,
    time::Duration,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Stay,
    Files,
    Verify,
    Change,
    Install,
}

enum Review {
    Settings(sso::Executable),
    Background(sso::Settings),
    Game(Box<play::Plan>, Option<sso::Settings>),
}

#[derive(Default)]
pub struct Session {
    pub visible: bool,
    root: PathBuf,
    updates: crate::server_files::Updates,
    updating: bool,
    native: Option<PathBuf>,
    offline: bool,
    use_sso: bool,
    proxy: Option<PathBuf>,
    setup: Option<Setup>,
    review: Option<Review>,
    proxy_child: Option<Child>,
    game: Option<Child>,
    handoff: bool,
    ready: bool,
    message: Option<String>,
}

impl Session {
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

    fn preview_game(&self) -> Result<Review> {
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
        Ok(Review::Game(Box::new(plan), settings))
    }

    fn preview_background(&self) -> Result<Review> {
        ensure!(
            !self.active() && self.proxy_child.is_none(),
            "Check the existing proxy window."
        );
        let settings = self.inspect()?;
        ensure!(
            !settings.launch_startup || self.native.is_none(),
            "The proxy is configured to launch original EQ. Start it separately or change the setting in the proxy before using the Rust client."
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
            Review::Game(plan, expected) => {
                ensure!(
                    self.use_sso == expected.is_some(),
                    "Review the changed SSO selection."
                );
                if let Some(settings) = expected {
                    ensure!(
                        std::mem::take(&mut self.ready) && settings == self.inspect()?,
                        "Proxy settings changed. Confirm readiness again."
                    );
                    if plan.native_mode().is_none() {
                        sso::check_route(
                            self.proxy.as_deref().context("Select proxy")?,
                            &self.root,
                        )?;
                    }
                }
                self.ready = false;
                self.game = Some(play::launch(&plan)?);
                self.message = Some("Game started. You can leave the launcher open.".into());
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
            Review::Game(..) => "Launch game",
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
                        ui.colored_label(GOLD,"The proxy will also attempt to start original EQ. The launcher will leave Play to the proxy.");
                        if s.launch_admin {
                            ui.label("The proxy may request administrator access for EQ.");
                        }
                    }
                }
                Review::Game(plan, settings) => {
                    ui.label(plan.executable().display().to_string());
                    for arg in plan.args() {
                        ui.monospace(arg.to_string_lossy());
                    }
                    ui.label(match plan.native_mode() {
                        Some(play::NativeMode::P99) => {
                            "Project 1999 login screen. Sign in from the game.".into()
                        }
                        Some(play::NativeMode::Proxy(addr)) => {
                            format!("Project 1999 login through your local proxy at {addr}.")
                        }
                        Some(play::NativeMode::Offline) => "Offline zone viewer".into(),
                        None if settings.is_some() => "Using your running P99 proxy.".into(),
                        None => "Uses the installation’s existing login settings.".into(),
                    });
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
        ui.horizontal_wrapped(|ui| {
            ui.strong("Game client");
            if ui
                .selectable_label(self.native.is_none(), "Original eqgame.exe")
                .clicked()
            {
                self.native = None;
                self.offline = false;
                self.ready = false;
            }
            if ui
                .selectable_label(self.native.is_some(), "Rust client")
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Choose a trusted Rust client")
                    .pick_file()
            {
                self.native = Some(path);
                self.offline = false;
                self.ready = false;
            }
        });
        if let Some(path) = &self.native {
            Self::path_line(ui, path);
            ui.horizontal_wrapped(|ui| {
                ui.strong("Start in");
                ui.selectable_value(&mut self.offline, false, "Project 1999");
                if ui
                    .selectable_value(&mut self.offline, true, "Offline viewer")
                    .changed()
                {
                    self.use_sso = false;
                    self.ready = false;
                }
            });
        }
    }

    fn proxy_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.offline,
                    egui::Checkbox::new(&mut self.use_sso, "Use P99 Login Proxy for SSO"),
                )
                .changed()
            {
                self.ready = false;
                self.message = None;
            }
            if self.use_sso {
                if ui.button("Choose proxy").clicked()
                    && let Some(exe) = rfd::FileDialog::new()
                        .set_title("Choose P99 Login Proxy")
                        .pick_file()
                {
                    self.proxy = Some(exe);
                    self.message = None;
                    self.ready = false;
                }
                if ui.button("Install proxy").clicked() {
                    self.setup = Some(Setup::default());
                }
            } else if self.offline {
                ui.colored_label(MUTED, "Unavailable offline");
            }
        });
        if !self.use_sso {
            return;
        }
        let Some(exe) = self.proxy.clone() else {
            ui.colored_label(
                MUTED,
                "Choose your existing proxy or install a verified copy.",
            );
            return;
        };
        Self::path_line(ui, &exe);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open proxy settings").clicked() {
                self.ask(sso::validate(&exe).map(Review::Settings));
            }
            if ui
                .add_enabled(
                    self.proxy_child.is_none() && !self.ready,
                    egui::Button::new("Start proxy in tray"),
                )
                .clicked()
            {
                self.ask(self.preview_background());
            }
        });
        ui.colored_label(MUTED, "In proxy settings, make this EQ folder primary and set up SSO. Keep account details there.");
        ui.checkbox(
            &mut self.ready,
            "The proxy is running and ready for this folder. It hasn’t started EQ.",
        );
    }

    fn launch_ui(&mut self, ui: &mut Ui) {
        let can_review = !self.use_sso || self.ready;
        let mode = if self.offline {
            "Offline zone viewer"
        } else if self.use_sso {
            if self.ready {
                "Project 1999 via proxy"
            } else {
                "Confirm proxy readiness first"
            }
        } else if self.native.is_some() {
            "Sign in to Project 1999 in the game"
        } else {
            "Use this installation’s login settings"
        };
        ui.add_space(4.);
        ui.horizontal(|ui| {
            ui.colored_label(MUTED, mode);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, "Review launch", can_review) {
                    self.ask(self.preview_game());
                }
            });
        });
    }

    pub fn draw(&mut self, ui: &mut Ui, health: &str, can_verify: bool) -> Action {
        self.poll(ui.ctx());
        ui.spacing_mut().item_spacing.y = 11.;
        let setup_open = self.setup.is_some();
        let enabled = self.review.is_none() && !self.active();
        let can_navigate = enabled && !self.updating;
        let mut back = false;
        let mut action = Action::Stay;
        ui.horizontal(|ui| {
            ui.heading(if setup_open {
                "Proxy setup"
            } else {
                "Play EverQuest"
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(setup) = &self.setup {
                    back = ui
                        .add_enabled(
                            can_navigate && !setup.busy(),
                            egui::Button::new("Back to Play"),
                        )
                        .clicked();
                } else {
                    ui.add_enabled_ui(can_navigate, |ui| {
                        ui.menu_button("More", |ui| {
                            if ui.button("Files & packs").clicked() {
                                action = Action::Files;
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
                }
            });
        });
        Self::path_line(ui, &self.root);
        if let Some(setup) = &mut self.setup {
            if let Some(exe) = setup.draw(ui, &self.root) {
                self.proxy = Some(exe);
                self.ready = false;
                self.message = Some("Proxy installed. Open its settings to complete setup.".into());
                self.setup = None;
            } else if back && !setup.busy() {
                self.setup = None;
            }
            return Action::Stay;
        }
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Installation health");
                ui.add_sized(
                    [(ui.available_width() - 118.).max(30.), 28.],
                    egui::Label::new(egui::RichText::new(health).color(MUTED))
                        .truncate()
                        .halign(egui::Align::Min),
                )
                .on_hover_text(health);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                });
            });
        });
        // The header reflects the last frame. Check this frame's exclusive
        // update state before navigating or enabling launch controls.
        self.updating = enabled
            && self
                .updates
                .draw(ui, &self.root, self.proxy_child.is_none());
        if self.updating {
            self.ready = false;
            return Action::Stay;
        }
        if can_navigate && action != Action::Stay {
            return action;
        }
        ui.add_enabled_ui(enabled, |ui| {
            card(ui, |ui| self.client_ui(ui));
            card(ui, |ui| self.proxy_ui(ui));
            if self.setup.is_none() && !self.active() && self.review.is_none() {
                self.launch_ui(ui);
            }
        });
        if let Some(msg) = &self.message {
            ui.colored_label(GOLD, msg);
        }
        if self.handoff && ui.button("Continue • EQ is closed").clicked() {
            self.handoff = false;
            self.ready = false;
            self.message = None;
        }
        self.confirm(ui.ctx());
        Action::Stay
    }
}
