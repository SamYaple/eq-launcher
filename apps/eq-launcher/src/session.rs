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
    pub fn show(&mut self, root: &Path) {
        if self.root != root {
            *self = Self {
                root: root.to_owned(),
                ..Default::default()
            };
        }
        self.updates.open(&self.root);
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

    fn proxy_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Choose existing proxy…").clicked()
                && let Some(exe) = rfd::FileDialog::new().pick_file()
            {
                self.proxy = Some(exe);
                self.message = None;
                self.ready = false;
            }
            if ui.button("Install proxy…").clicked() {
                self.setup = Some(Setup::default());
            }
        });
        let Some(exe) = self.proxy.clone() else {
            return;
        };
        ui.label(exe.display().to_string());
        ui.label("For first use, open the proxy and save this EQ directory as primary. Set up SSO there. Keep your account details in the proxy.");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open proxy settings…").clicked() {
                self.ask(sso::validate(&exe).map(Review::Settings));
            }
            if ui
                .add_enabled(
                    self.proxy_child.is_none() && !self.ready,
                    egui::Button::new("Start proxy in tray…"),
                )
                .clicked()
            {
                self.ask(self.preview_background());
            }
        });
        ui.checkbox(
            &mut self.ready,
            "The proxy is running and ready for this folder. It hasn’t already started my game.",
        );
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        self.poll(ui.ctx());
        ui.label(egui::RichText::new("Play EverQuest").size(28.).strong());
        ui.label(self.root.display().to_string());
        if let Some(setup) = &mut self.setup {
            if let Some(exe) = setup.draw(ui, &self.root) {
                self.proxy = Some(exe);
                self.ready = false;
                self.message = Some("Proxy installed. Open its settings to complete setup.".into());
                self.setup = None;
            } else if ui
                .add_enabled(!setup.busy(), egui::Button::new("Back to Play"))
                .clicked()
            {
                self.setup = None;
            }
            return;
        }
        if !self.active()
            && self.review.is_none()
            && self
                .updates
                .draw(ui, &self.root, self.proxy_child.is_none())
        {
            self.ready = false;
            return;
        }
        ui.add_enabled_ui(self.review.is_none() && !self.active(), |ui| {
            card(ui, |ui| {
                ui.strong("Game client");
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .selectable_label(self.native.is_none(), "Original eqgame.exe")
                        .clicked()
                    {
                        self.native = None;
                        self.offline = false;
                        self.ready = false;
                    }
                    if ui
                        .selectable_label(self.native.is_some(), "Rust client…")
                        .clicked()
                        && let Some(path) = rfd::FileDialog::new().pick_file()
                    {
                        self.native = Some(path);
                        self.offline = false;
                        self.ready = false;
                    }
                });
                if let Some(path) = &self.native {
                    ui.label(path.display().to_string());
                    ui.horizontal(|ui| {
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
                ui.colored_label(
                    MUTED,
                    "Choose a trusted client compatible with this installation and server.",
                );
            });
            ui.add_space(8.);
            card(ui, |ui| {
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
                    self.proxy_ui(ui);
                }
            });
            ui.add_space(8.);
            if primary(ui, "Review launch…", !self.use_sso || self.ready) {
                self.ask(self.preview_game());
            }
            if ui.button("Back to installation health").clicked() {
                self.visible = false;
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
    }
}
