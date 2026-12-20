#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod brand;
mod install;
mod job;
mod proxy_setup;
mod review;
mod server_files;
mod session;
mod view;

#[cfg(test)]
mod graphics_choice_tests;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use eframe::egui::{self, RichText, Ui};
use eq_install::{Kind, Selection, manifest};
use job::{Job, Outcome, Request};
use std::{collections::BTreeSet, path::PathBuf, sync::mpsc::TryRecvError, time::Duration};
use view::*;

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([680., 510.])
            .with_min_inner_size([585., 450.]),
        ..Default::default()
    };
    eframe::run_native(
        "EQ Launcher",
        opts,
        Box::new(|cc| {
            theme(&cc.egui_ctx);
            Ok(Box::new(Launcher::new()?))
        }),
    )
}

struct Catalog {
    bytes: Vec<u8>,
    name: String,
    profiles: Vec<String>,
    profile: String,
    single_graphics: bool,
    options: Vec<manifest::Choice>,
    extras: BTreeSet<String>,
    conflict: Option<String>,
}

impl Catalog {
    fn demo() -> Result<Self> {
        Self::load(
            include_bytes!("../../../manifests/demo.json").to_vec(),
            "Demo · synthetic files".into(),
        )
    }
    fn load(bytes: Vec<u8>, name: String) -> Result<Self> {
        let profiles = manifest::profiles(&bytes)?;
        let profile = profiles.first().context("No profiles available")?.clone();
        let options = manifest::choices(&bytes, &profile)?;
        let single_graphics = manifest::single_graphics(&bytes, &profile)?;
        let conflict = manifest::resolve(&bytes, &profile, &[])
            .err()
            .map(|e| e.to_string());
        Ok(Self {
            bytes,
            name,
            profiles,
            profile,
            single_graphics,
            options,
            extras: BTreeSet::new(),
            conflict,
        })
    }

    fn open(path: PathBuf) -> Result<Self> {
        use std::io::Read;
        let file = std::fs::File::open(&path)?;
        ensure!(file.metadata()?.is_file(), "Choose a regular manifest file");
        let mut bytes = vec![];
        const LIMIT: u64 = 16 * 1024 * 1024;
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= LIMIT, "Manifest exceeds 16 MiB");
        Self::load(
            bytes,
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn selection(&self) -> Result<Selection> {
        let extras: Vec<_> = self.extras.iter().cloned().collect();
        manifest::resolve(&self.bytes, &self.profile, &extras)
    }

    // Missing original files must be supplied as stock before a switch.
    // A loose replacement from a donor would leave nothing to restore.
    fn repair_selection(&self) -> Result<Selection> {
        if !self.single_graphics {
            return self.selection();
        }
        let extras = self.extras.iter().cloned().collect::<Vec<_>>();
        let mut selection = self.selection()?;
        let originals = manifest::texture_changes(&self.bytes, &self.profile, &extras)?;
        for change in originals {
            let index = selection
                .files
                .binary_search_by(|f| f.path.cmp(&change.original.path))
                .map_err(|_| anyhow::anyhow!("Missing original texture in selection"))?;
            selection.files[index] = change.original;
        }
        Ok(selection)
    }

    fn switch_profile(&mut self, profile: String) -> Result<()> {
        let options = manifest::choices(&self.bytes, &profile)?;
        let single_graphics = manifest::single_graphics(&self.bytes, &profile)?;
        self.profile = profile;
        self.options = options;
        self.single_graphics = single_graphics;
        self.extras.clear();
        Ok(())
    }

    /// Return true when another checkbox also needs to be redrawn.
    fn set_extra(&mut self, index: usize, enabled: bool) -> bool {
        let item = &self.options[index];
        if !enabled {
            self.extras.remove(&item.id);
            return false;
        }
        let mut replaced = false;
        if self.single_graphics && item.graphics {
            for other in &self.options {
                if other.graphics && other.id != item.id {
                    replaced |= self.extras.remove(&other.id);
                }
            }
        }
        self.extras.insert(item.id.clone());
        replaced
    }

    fn controls(&mut self, ui: &mut Ui) -> Result<bool> {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| -> Result<()> {
            field_name(ui, "Inventory");
            ui.colored_label(MUTED, &self.name);
            if ui.button("Open JSON…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Manifest", &["json"])
                    .pick_file()
            {
                *self = Self::open(path)?;
                changed = true;
            }
            Ok(())
        })
        .inner?;
        if self.name == "Demo · synthetic files" {
            ui.colored_label(
                GOLD,
                "For a real scan, open Titanium.inventory.json from your installed game.",
            );
        }
        ui.horizontal_wrapped(|ui| {
            field_name(ui, "Profile");
            let mut profile = self.profile.clone();
            egui::ComboBox::from_id_salt("profile")
                .selected_text(&profile)
                .show_ui(ui, |ui| {
                    for name in &self.profiles {
                        ui.selectable_value(&mut profile, name.clone(), name);
                    }
                });
            if profile != self.profile {
                self.switch_profile(profile)?;
                changed = true;
            }
            ui.colored_label(
                MUTED,
                if self.single_graphics {
                    "Original eqgame.exe"
                } else {
                    "Rust client"
                },
            );
            Ok::<_, anyhow::Error>(())
        })
        .inner?;
        for (kind, label) in [
            (Some(Kind::Required), "Content"),
            (Some(Kind::Map), "Map packs"),
            (Some(Kind::Skin), "UI skins"),
            (None, "Graphics packs"),
        ] {
            let mut options = self
                .options
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    if item.graphics {
                        kind.is_none()
                    } else {
                        kind.as_ref() == Some(&item.kind)
                    }
                })
                .peekable();
            if options.peek().is_none() {
                continue;
            }
            ui.spacing_mut().interact_size.y = 22.;
            let mut toggles = Vec::new();
            ui.horizontal_wrapped(|ui| {
                field_name(ui, label);
                if kind.is_none() {
                    ui.colored_label(
                        MUTED,
                        if self.single_graphics {
                            "Choose one or none"
                        } else {
                            "Select any"
                        },
                    );
                }
                for (index, item) in options {
                    let mut enabled = self.extras.contains(&item.id);
                    if ui
                        .push_id(&item.id, |ui| {
                            ui.checkbox(&mut enabled, &item.label)
                                .on_hover_text(&item.id)
                        })
                        .inner
                        .changed()
                    {
                        toggles.push((index, enabled));
                    }
                }
            });
            for (index, enabled) in toggles {
                if self.set_extra(index, enabled) {
                    ui.ctx()
                        .request_discard("Refresh the previous graphics pack checkbox");
                }
                changed = true;
            }
        }
        if changed {
            self.conflict = self.selection().err().map(|e| e.to_string());
        }
        if let Some(conflict) = &self.conflict {
            ui.colored_label(GOLD, conflict);
        }
        Ok(changed)
    }
}

fn entry(
    ui: &mut Ui,
    icon: brand::Icon,
    title: &str,
    detail: &str,
    action: &str,
    featured: bool,
) -> bool {
    let mut clicked = false;
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(62.);
            brand::icon(ui, icon);
            ui.add_space(6.);
            let info_width = ui.available_width() - 150.;
            ui.allocate_ui_with_layout(
                egui::vec2(info_width, 60.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(info_width);
                    ui.add_space(3.);
                    ui.label(RichText::new(title).size(20.).strong());
                    ui.add(egui::Label::new(RichText::new(detail).color(MUTED)).truncate())
                        .on_hover_text(detail);
                },
            );
            let mut button = egui::Button::new(action);
            if featured {
                button = egui::Button::new(RichText::new(action).strong().color(INK)).fill(GOLD);
            }
            clicked = ui.add_sized([142., 38.], button).clicked();
        });
    });
    clicked
}

struct Launcher {
    files: bool,
    reveal_results: bool,
    session: session::Session,
    install: Option<install::Wizard>,
    catalog: Catalog,
    target: Option<PathBuf>,
    donor: Option<PathBuf>,
    job: Option<Job>,
    output: Option<Outcome>,
    confirming: bool,
    review: Option<review::Review>,
    error: Option<String>,
}

impl Launcher {
    fn new() -> Result<Self> {
        Ok(Self {
            files: false,
            reveal_results: false,
            session: session::Session::default(),
            install: None,
            catalog: Catalog::demo()?,
            target: None,
            donor: None,
            job: None,
            output: None,
            confirming: false,
            review: None,
            error: None,
        })
    }

    fn start(&mut self, request: Request) {
        self.files = true;
        self.confirming = false;
        self.output = None;
        self.review = None;
        self.error = None;
        let Some(target) = self.target.clone() else {
            return;
        };
        let selection = if matches!(&request, Request::Preview(_)) {
            self.catalog.repair_selection()
        } else {
            self.catalog.selection()
        };
        match selection {
            Ok(selection) => {
                self.review = Some(review::Review::load(
                    review::config_path(),
                    &target,
                    selection.clone(),
                ));
                self.job = Some(Job::start(request, target, selection));
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn ready_plan(&self) -> Option<&eq_install::repair::Plan> {
        let Outcome::Preview(plan) = self.output.as_ref()? else {
            return None;
        };
        (self.target.is_some()
            && self.donor.is_some()
            && self.job.is_none()
            && self.error.is_none()
            && !plan.additions().is_empty()
            && !plan.budgets().is_empty()
            && plan.space_error().is_none())
        .then_some(plan)
    }

    fn preview_graphics(&mut self) {
        let extras = self.catalog.extras.iter().cloned().collect::<Vec<_>>();
        match manifest::texture_changes(&self.catalog.bytes, &self.catalog.profile, &extras) {
            Ok(files) => self.start(Request::PreviewGraphics(self.donor.clone(), files)),
            Err(e) => {
                self.output = None;
                self.confirming = false;
                self.error = Some(format!("{e:#}"));
            }
        }
    }

    fn ready_graphics(&self) -> Option<&eq_install::repair::graphics::Plan> {
        let Outcome::Graphics(plan) = self.output.as_ref()? else {
            return None;
        };
        (self.target.is_some()
            && self.catalog.single_graphics
            && self.job.is_none()
            && self.error.is_none()
            && !plan.changes().is_empty()
            && !plan.budgets().is_empty())
        .then_some(plan)
    }

    fn request_confirmation(&mut self) {
        self.confirming = self.ready_plan().is_some() || self.ready_graphics().is_some();
    }

    fn answer_confirmation(&mut self, approved: bool) {
        if !std::mem::take(&mut self.confirming) || !approved {
            return;
        }
        if self.ready_graphics().is_some()
            && let Some(Outcome::Graphics(plan)) = self.output.take()
        {
            self.start(Request::ApplyGraphics(plan));
        } else if self.ready_plan().is_some()
            && let Some(Outcome::Preview(plan)) = self.output.take()
        {
            self.start(Request::Apply(plan));
        }
    }

    fn poll(&mut self) {
        let Some(job) = self.job.as_ref() else { return };
        match job.result.try_recv() {
            Ok(Ok(result)) => self.output = Some(result),
            Ok(Err(e)) => {
                self.error = Some(format!(
                    "{e:#}. Check the folders and preview again before retrying."
                ))
            }
            Err(TryRecvError::Disconnected) => {
                self.error =
                    Some("The operation stopped. Scan again to check the current files.".into())
            }
            Err(TryRecvError::Empty) => return,
        }
        self.job = None;
    }

    fn settings(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            let mut changed = folder(ui, "Installation", &mut self.target);
            changed |= folder(ui, "Source folder", &mut self.donor);
            ui.label(
                RichText::new(
                    "For repairs, choose a second EQ folder as the source. Scans are read-only.",
                )
                .color(MUTED),
            );
            ui.separator();
            match self.catalog.controls(ui) {
                Ok(c) => changed |= c,
                Err(e) => {
                    self.confirming = false;
                    self.output = None;
                    self.error = Some(format!("Could not load inventory. {e:#}"));
                    return;
                }
            }
            if changed {
                self.confirming = false;
                self.output = None;
                self.error = None;
            }
        });
        let original =
            self.catalog.single_graphics && self.catalog.options.iter().any(|item| item.graphics);
        if original {
            ui.label("Repair adds missing stock files. Choose a source folder for new packs. Clear graphics to restore originals.");
        }
        ui.horizontal_wrapped(|ui| {
            let ready = self.target.is_some() && self.catalog.conflict.is_none();
            if primary(ui, "Verify files", ready) {
                self.start(Request::Scan);
            }
            if ui
                .add_enabled(
                    ready && self.donor.is_some(),
                    egui::Button::new("Preview repair").min_size(egui::vec2(132., 34.)),
                )
                .clicked()
                && let Some(donor) = self.donor.clone()
            {
                self.start(Request::Preview(donor));
            }
            if original
                && ui
                    .add_enabled(
                        ready,
                        egui::Button::new("Preview graphics change")
                            .min_size(egui::vec2(172., 34.)),
                    )
                    .clicked()
            {
                self.preview_graphics();
            }
        });
    }

    fn results(&mut self, ui: &mut Ui) {
        if let Some(job) = &self.job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.strong(job.label);
                if ui.button("Cancel").clicked() {
                    job.cancel();
                }
            });
            let (done, total) = job.progress();
            if total > 0 {
                ui.add(egui::ProgressBar::new(done as f32 / total as f32).show_percentage());
            }
            ui.ctx().request_repaint_after(Duration::from_millis(80));
        } else if let Some(error) = &self.error {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        } else {
            match &self.output {
                None => {}
                Some(Outcome::Scanned(result, added)) => {
                    ui.strong(format!("Scan results   /   {}", result.revision));
                    if let Some(review) = &mut self.review {
                        review.draw(ui, result, *added);
                    }
                }
                Some(Outcome::GraphicsApplied(result, count)) => {
                    ui.colored_label(
                        MINT,
                        format!("Updated {count} textures. Original files are backed up."),
                    );
                    if let Some(review) = &mut self.review {
                        review.draw(ui, result, 0);
                    }
                }
                Some(Outcome::Graphics(plan)) => {
                    ui.strong("Graphics preview");
                    if plan.changes().is_empty() {
                        ui.colored_label(MINT, "No graphics changes needed.");
                    } else {
                        ui.label(
                            "No changes yet. Originals and packs will stay available locally.",
                        );
                        texture_list(ui, plan);
                        storage(ui, plan.budgets(), None);
                        if primary(
                            ui,
                            "Review graphics change…",
                            self.ready_graphics().is_some(),
                        ) {
                            self.request_confirmation();
                        }
                    }
                }
                Some(Outcome::Preview(plan)) => {
                    repair_issues(ui, plan);
                    if primary(ui, "Review repair…", self.ready_plan().is_some()) {
                        self.request_confirmation();
                    }
                }
            }
        }
    }

    fn home(&mut self, ui: &mut Ui) {
        use brand::Icon;
        let selected = self.target.is_some();
        let path = self.target.as_ref().map(|p| p.display().to_string());
        if entry(
            ui,
            Icon::Play,
            "Play EverQuest",
            path.as_deref()
                .unwrap_or("Choose your EQ folder to set up Play and SSO."),
            if selected {
                "Play & SSO…"
            } else {
                "Choose folder…"
            },
            true,
        ) {
            if !selected {
                self.target = rfd::FileDialog::new()
                    .set_title("Installation")
                    .pick_folder();
            }
            if let Some(target) = &self.target {
                self.session.show(target);
            }
        }
        ui.add_space(6.);
        if entry(
            ui,
            Icon::Disc,
            "Install Titanium",
            "Use Internet Archive, a ZIP or five local ISOs.",
            "New install…",
            false,
        ) {
            self.install = Some(install::Wizard::default());
        }
        ui.add_space(6.);
        if entry(
            ui,
            Icon::Check,
            "Files & packs",
            "Check files, review repairs and select packs.",
            "Manage files",
            false,
        ) {
            self.files = true;
        }
        if selected
            && ui.button("Change game folder…").clicked()
            && let Some(target) = rfd::FileDialog::new()
                .set_title("Installation")
                .pick_folder()
        {
            self.target = Some(target);
            self.donor = None;
            self.output = None;
            self.review = None;
            self.error = None;
            self.catalog = Catalog::demo().expect("embedded demo validated at startup");
        }
    }

    fn page(&mut self, ui: &mut Ui) {
        if self.session.visible {
            self.session.draw(ui);
            if self.session.take_inventory_change()
                && let Some(root) = &self.target
            {
                self.output = None;
                self.review = None;
                match Catalog::open(root.join(eq_install::titanium::INVENTORY)) {
                    Ok(catalog) => {
                        self.catalog = catalog;
                        self.error = None;
                    }
                    Err(e) => {
                        self.files = true;
                        self.error = Some(format!("Could not reload the updated inventory. {e:#}"));
                    }
                }
            }
            return;
        }
        if let Some(wizard) = &mut self.install {
            let action = wizard.draw(ui);
            match action {
                install::Action::Back => self.install = None,
                install::Action::Play(ref path) | install::Action::Verify(ref path) => {
                    self.install = None;
                    self.target = Some(path.clone());
                    self.donor = None;
                    self.output = None;
                    self.review = None;
                    self.error = None;
                    self.files = matches!(action, install::Action::Verify(_));
                    match Catalog::open(path.join(eq_install::titanium::INVENTORY)) {
                        Ok(catalog) => {
                            self.catalog = catalog;
                            if self.files {
                                self.start(Request::Scan);
                            } else {
                                self.session.show(path);
                            }
                        }
                        Err(e) => {
                            self.files = true;
                            self.error =
                                Some(format!("Could not load the installed inventory. {e:#}"));
                        }
                    }
                }
                install::Action::Stay => (),
            }
            return;
        }
        if !self.files {
            self.home(ui);
            return;
        }
        let idle = self.job.is_none() && !self.confirming;
        ui.horizontal(|ui| {
            ui.heading("Files & packs");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(idle, egui::Button::new("Back to launcher"))
                    .clicked()
                {
                    self.files = false;
                    self.output = None;
                    self.review = None;
                    self.error = None;
                }
            });
        });
        ui.add_enabled_ui(idle, |ui| self.settings(ui));
        if self.job.is_some() || self.output.is_some() || self.error.is_some() {
            if std::mem::take(&mut self.reveal_results) {
                ui.scroll_to_cursor(Some(egui::Align::Min));
            }
            ui.add_enabled_ui(!self.confirming, |ui| card(ui, |ui| self.results(ui)));
        }
    }

    fn draw(&mut self, ui: &mut Ui) {
        let was_running = self.job.is_some();
        self.poll();
        if was_running && self.job.is_none() {
            self.reveal_results = true;
        }
        let page = (self.session.visible, self.install.is_some(), self.files);
        let home = page == (false, false, false);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(INK))
            .show(ui, |ui| {
                brand::banner(ui, home);
                egui::ScrollArea::vertical().id_salt(page).show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(18, if home { 14 } else { 6 }))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            self.page(ui);
                        });
                });
            });
        if page != (self.session.visible, self.install.is_some(), self.files) {
            ui.ctx().request_repaint();
        }
        if self.confirming {
            let answer = if let Some(plan) = self.ready_graphics() {
                confirm_graphics(ui.ctx(), plan, self.donor.as_deref())
            } else {
                match (self.ready_plan(), &self.target, &self.donor) {
                    (Some(plan), Some(target), Some(donor)) => {
                        confirm_repair(ui.ctx(), plan, target, donor)
                    }
                    _ => Some(false),
                }
            };
            if let Some(approved) = answer {
                self.answer_confirmation(approved);
            }
        }
    }
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui);
    }
}
