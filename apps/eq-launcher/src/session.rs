//! Explicit Play and standalone proxy handoff. No credentials or automatic login.
use crate::{job::Downloads, proxy_setup::Job, view::*};
use anyhow::{Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::play::choice::Choice;
use eq_install::{play, sso};
use std::{
    path::{Path, PathBuf},
    process::Child,
    time::Duration,
};

mod ma_client;
mod maps;
mod remembered;
#[cfg(test)]
mod tests;
mod verified_launch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Stay,
    Seeding,
    Files,
    Verify,
    Change,
    Refresh,
    Install,
}

enum ClientSelection {
    Managed,
    Local(PathBuf, bool),
}

#[derive(Default)]
pub struct Session {
    pub visible: bool,
    pub(super) downloads: Downloads,
    root: PathBuf,
    updates: crate::server_files::Updates,
    updating: bool,
    transfer_editor: Option<crate::transfer_limits::Editor>,
    native: Option<PathBuf>,
    map_options: Vec<maps::Pack>,
    map_packs: Vec<String>,
    installed_maps: Option<Vec<String>>,
    graphics_options: Vec<maps::Pack>,
    graphics_packs: Vec<String>,
    installed_graphics: Option<Vec<String>>,
    client_file: Option<PathBuf>,
    restoring: Option<remembered::Load>,
    managed_client: bool,
    manual_saved: bool,
    ma_dialog: Option<ma_client::Dialog>,
    automatic: Option<ma_client::Dialog>,
    selection: Option<ClientSelection>,
    offline: bool,
    use_sso: bool,
    managed: Option<Job>,
    launch_after_proxy: bool,
    proxy_child: Option<Child>,
    game: Option<Child>,
    verifying: Option<verified_launch::Pending>,
    message: Option<String>,
}

impl Session {
    pub(super) fn set_downloads(&mut self, downloads: Downloads) {
        self.downloads = downloads;
        if !downloads.ma {
            self.automatic = None;
            self.ma_dialog = None;
            self.selection = None;
        }
    }

    // Never silently switch a saved client or bypass the selected login route.
    fn unavailable_selection(&self) -> Option<&'static str> {
        if self.native.is_some() && !self.downloads.ma {
            Some("MA Client is unavailable. Select Titanium Client or refresh downloads.")
        } else if self.use_sso && !self.downloads.proxy {
            Some("P99 Login Proxy is unavailable. Turn it off or refresh downloads.")
        } else {
            None
        }
    }

    fn check_downloads(&self) -> Result<()> {
        if let Some(reason) = self.unavailable_selection() {
            anyhow::bail!(reason);
        }
        Ok(())
    }

    pub(super) fn can_restart(&self) -> bool {
        self.can_refresh_inventory()
            && self.automatic.is_none()
            && self.restoring.is_none()
            && self.transfer_editor.is_none()
            && !self.updates.visible()
    }

    pub fn start_auto_update(&mut self) {
        if self.downloads.ma
            && eq_install::ma_update::configured()
            && self.visible
            && !self.active()
            && (self.native.is_none() || self.managed_client)
        {
            self.automatic = Some(ma_client::Dialog::start(ma_client::Trigger::Startup));
        }
    }

    pub(super) fn can_refresh_inventory(&self) -> bool {
        self.verifying.is_none()
            && !self.updating
            && self.ma_dialog.is_none()
            && self.selection.is_none()
            && self.managed.is_none()
    }

    fn select_client(&mut self, path: PathBuf) {
        self.native = Some(path);
        self.installed_maps = None;
        self.installed_graphics = None;
        self.offline = false;
        self.message = None;
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manual_client(&self, root: &Path) -> Option<PathBuf> {
        if self.root == root && !self.managed_client {
            self.native.clone()
        } else {
            None
        }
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
                downloads: self.downloads,
                map_options: std::mem::take(&mut self.map_options),
                graphics_options: std::mem::take(&mut self.graphics_options),
                ..Default::default()
            };
        }
        self.installed_maps = None;
        self.installed_graphics = None;
        self.updating = false;
        self.visible = true;
    }

    pub fn take_inventory_change(&mut self) -> bool {
        std::mem::take(&mut self.updates.changed)
    }

    pub fn active(&self) -> bool {
        self.game.is_some()
    }

    fn preview_game(&self) -> Result<play::Plan> {
        self.check_downloads()?;
        self.check_remembered_client()?;
        ensure!(!self.active(), "A game launch is already active.");
        ensure!(
            !self.use_sso || !self.offline,
            "Turn off offline mode to use SSO."
        );
        if let Some(client) = &self.native {
            let mode = if self.use_sso {
                // The proxy owns its settings. Read the game's local login address
                // for MA, which does not consume eqhost.txt itself.
                play::NativeMode::Proxy(sso::game_endpoint(&self.root).map_err(|_| anyhow::anyhow!(
                    "Finish setup in P99 Login Proxy for this EQ folder, then choose Launch EQ again."
                ))?)
            } else if self.offline {
                play::NativeMode::Offline
            } else {
                play::NativeMode::P99
            };
            self.check_map_selection()?;
            self.check_graphics_selection()?;
            play::preview_native_with_packs(
                &self.root,
                client,
                mode,
                &self.map_packs,
                &self.graphics_packs,
            )
        } else {
            play::preview(&self.root, None)
        }
    }

    fn launch_game(&mut self) -> Result<()> {
        self.check_downloads()?;
        ensure!(
            self.can_refresh_inventory() && !self.active(),
            "Finish the current setup first."
        );
        if self.use_sso && !sso::detected()? {
            self.begin_proxy(true)?;
            return Ok(());
        }
        self.start_game()
    }

    fn start_game(&mut self) -> Result<()> {
        let plan = self.preview_game()?;
        eq_install::titanium::profile::check_launch(plan.root(), plan.native_mode(), self.use_sso)?;
        if plan.verifies_graphics() {
            self.message = None;
            self.verifying = Some(verified_launch::Pending::start(plan)?);
        } else {
            self.started(play::launch(&plan)?);
        }
        Ok(())
    }

    fn started(&mut self, child: Child) {
        self.game = Some(child);
        self.message = Some("Game started. You can leave the launcher open.".into());
    }

    fn begin_proxy(&mut self, launch: bool) -> Result<()> {
        ensure!(self.downloads.proxy, "P99 Login Proxy is unavailable.");
        self.message = None;
        self.managed = Some(Job::managed(self.root.clone())?);
        self.launch_after_proxy = launch;
        Ok(())
    }

    fn finish_proxy(&mut self, result: Result<Option<Child>>) {
        self.managed = None;
        let launch = std::mem::take(&mut self.launch_after_proxy);
        match result {
            Err(error) => {
                self.use_sso = false;
                self.message = Some(format!("Could not start P99 Login Proxy. {error:#}"));
            }
            Ok(child) => {
                if let Some(child) = child {
                    self.proxy_child = Some(child);
                }
                if launch
                    && self.use_sso
                    && let Err(error) = self.start_game()
                {
                    self.message = Some(format!("{error:#}"));
                }
            }
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = self
            .verifying
            .as_ref()
            .and_then(|pending| pending.poll(ctx))
        {
            self.verifying = None;
            match result {
                Ok(child) => self.started(child),
                Err(error) => self.message = Some(format!("{error:#}")),
            }
        }
        if let Some(result) = self.managed.as_ref().and_then(Job::poll) {
            self.finish_proxy(result);
        }
        for (child, game) in [(&mut self.game, true), (&mut self.proxy_child, false)] {
            let Some(running) = child else { continue };
            match running.try_wait() {
                Ok(None) => ctx.request_repaint_after(Duration::from_millis(700)),
                Ok(Some(status)) => {
                    *child = None;
                    if game {
                        self.message = Some(format!("The game exited ({status})."));
                    }
                }
                Err(err) => self.message = Some(format!("Check the running application. {err}")),
            }
        }
    }

    fn select_ma(&mut self, selection: ClientSelection) {
        self.automatic = None;
        self.selection = Some(selection);
    }

    fn confirm_client(&mut self, ctx: &egui::Context) {
        let Some(accept) = confirmation(ctx, "I accept the risk", |ui| {
            ui.heading("Use MA Client at your own risk");
            ui.add_space(8.);
            ui.colored_label(GOLD,"MA Client is a third-party client. Do not assume it or any other third-party client is safe.");
            ui.add_space(8.);
            ui.label("You could lose access to your characters or accounts, including through suspension or a permanent ban.");
            ui.add_space(8.);
            ui.strong("You accept all risk. We are in no way responsible for what happens to your characters or accounts.");
        }) else {
            return;
        };
        let Some(selection) = self.selection.take() else {
            return;
        };
        if accept {
            match selection {
                ClientSelection::Managed => {
                    self.ma_dialog = Some(ma_client::Dialog::start(ma_client::Trigger::Switch))
                }
                ClientSelection::Local(path, managed) => {
                    self.select_client(path.clone());
                    self.remember(if managed {
                        Choice::Managed
                    } else {
                        Choice::Manual(path)
                    });
                }
            }
        }
    }

    fn client_action(&mut self, action: ma_client::Action) {
        use ma_client::{Action, Trigger};
        if matches!(action, Action::Stay) {
            return;
        }
        self.ma_dialog = None;
        match action {
            Action::Stay | Action::Close => (),
            Action::Unavailable => {
                self.downloads.ma = false;
                self.message = Some("MA Client is unavailable. Refresh downloads in More.".into());
            }
            Action::Error(message) => self.message = Some(message),
            Action::Select(path, managed) => self.select_ma(ClientSelection::Local(path, managed)),
            Action::Managed(path, trigger, notice) => {
                if trigger == Trigger::Switch {
                    self.select_client(path);
                    self.remember(Choice::Managed);
                } else if self.managed_client {
                    self.native = Some(path);
                    self.installed_maps = None;
                    self.installed_graphics = None;
                } else {
                    return;
                }
                if trigger == Trigger::Launch
                    && let Err(error) = self.launch_game()
                {
                    self.message = Some(format!("{error:#}"));
                    return;
                }
                if notice.is_some() {
                    self.message = notice;
                }
            }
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
                    self.installed_maps = None;
                    self.installed_graphics = None;
                    self.remember(Choice::Original);
                    self.offline = false;
                }
                if ui
                    .add_enabled(self.downloads.ma, |ui: &mut Ui| {
                        choice(ui, self.native.is_some(), MA_CLIENT)
                    })
                    .on_disabled_hover_text("No MA Client download is available for this system.")
                    .clicked()
                {
                    self.select_ma(ClientSelection::Managed);
                }
            });
            if !self.managed_client
                && let Some(path) = &self.native
            {
                Self::path_line(ui, path);
            }
        });
        if self.native.is_some() && self.downloads.ma {
            field(ui, "Start in", |ui| {
                ui.horizontal_wrapped(|ui| {
                    if choice(ui, !self.offline, "Project 1999").clicked() {
                        self.offline = false;
                    }
                    if choice(ui, self.offline, "Offline viewer").clicked() {
                        self.offline = true;
                        self.use_sso = false;
                    }
                })
            });
            self.packs_ui(ui);
        }
    }

    fn proxy_ui(&mut self, ui: &mut Ui) {
        field(ui, "Single sign-on", |ui| {
            let available = self.downloads.proxy && crate::proxy_setup::SUPPORTED;
            if ui.add_enabled(available && !self.offline,egui::Checkbox::new(&mut self.use_sso,"Use P99 Login Proxy"))
                .on_hover_text("Installs P99 Login Proxy in this EQ folder if missing and starts it if needed.")
                .on_disabled_hover_text(if available { "Unavailable offline" } else { "No P99 Login Proxy download is available for this system." })
                .changed() && self.use_sso && let Err(error)=self.begin_proxy(false) {
                    self.finish_proxy(Err(error));
                }
            if self.use_sso && !available && ui.link("Turn off proxy").clicked() {
                self.use_sso = false;
            }
            #[cfg(target_os = "macos")]
            ui.small(
                "Choose this EQ folder in the proxy on first use. Mac proxy settings are shared.",
            );
        });
    }

    fn launch_ui(&mut self, ui: &mut Ui) {
        ui.add_space(4.);
        let unavailable = self.unavailable_selection();
        if let Some(reason) = unavailable {
            ui.colored_label(GOLD, reason);
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(
                    ui,
                    "Launch EQ",
                    unavailable.is_none() && self.can_refresh_inventory(),
                ) {
                    if self.managed_client {
                        self.automatic = None;
                        self.ma_dialog = Some(ma_client::Dialog::start(ma_client::Trigger::Launch));
                    } else if let Err(error) = self.launch_game() {
                        self.message = Some(format!("{error:#}"));
                    }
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
        let idle = !self.active() && self.can_refresh_inventory();
        if idle
            && let Some(task) = &mut self.automatic
            && !task.startup_pending(ui.ctx())
        {
            let task = self.automatic.take().unwrap();
            if task.has_offer() {
                self.ma_dialog = Some(task);
            }
        }
        let enabled = !self.active()
            && self.verifying.is_none()
            && self.ma_dialog.is_none()
            && self.selection.is_none()
            && self.managed.is_none();
        let can_navigate = enabled && !self.updating;
        let mut action = Action::Stay;
        ui.horizontal(|ui| {
            ui.heading("Play EverQuest");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_share = seeding.is_some() && (can_navigate || self.active());
                let previous = self.transfer_editor.take();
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
                    self.transfer_editor = crate::transfer_limits::play_menu(ui, previous);
                    if ui.button("Refresh downloads").clicked() {
                        action = Action::Refresh;
                        ui.close();
                    }
                    if ui
                        .add_enabled(self.downloads.ma, egui::Button::new("MA Client options"))
                        .clicked()
                    {
                        self.automatic = None;
                        self.ma_dialog = Some(ma_client::Dialog::open());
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
        Self::path_line(ui, &self.root);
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
            && self
                .updates
                .draw(ui, &self.root, self.proxy_child.is_none(), release);
        if self.updating {
            return Action::Stay;
        }
        if action == Action::Seeding || (can_navigate && action != Action::Stay) {
            self.installed_maps = None;
            self.installed_graphics = None;
            return action;
        }
        ui.add_enabled_ui(enabled, |ui| {
            form_card(ui, |ui| self.client_ui(ui));
            form_card(ui, |ui| self.proxy_ui(ui));
            if !self.active() && self.verifying.is_none() {
                self.launch_ui(ui);
            }
        });
        if let Some(pending) = &self.verifying {
            pending.draw(ui);
        }
        if let Some(task) = &self.managed {
            task.draw(ui);
        }
        if let Some(msg) = &self.message {
            ui.colored_label(GOLD, msg);
        }
        if self.selection.is_some() {
            self.confirm_client(ui.ctx());
        } else if let Some(dialog) = &mut self.ma_dialog {
            let action = dialog.draw(ui.ctx());
            self.client_action(action);
        }
        Action::Stay
    }
}
