use super::*;
use proxy_install::{Change, Operation};

/// Preview reads and hashes an executable on a worker. A separate approved
/// worker may stage an update. Neither operation changes the selected proxy.
#[derive(Default)]
pub(super) struct Maintenance {
    check: Option<mpsc::Receiver<Result<Change>>>,
    plan: Option<Change>,
    job: Option<Job>,
    message: Option<String>,
}

impl Maintenance {
    pub(super) fn busy(&self) -> bool {
        self.check.is_some() || self.plan.is_some() || self.job.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.check = None;
        self.plan = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn check(&mut self, operation: Operation, game_root: PathBuf) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let result = (|| {
                let root = proxy_install::managed_directory()?;
                ensure!(
                    root.try_exists()?,
                    "No managed proxy found. Enable SSO in Play to install it first."
                );
                outside_game(&root, &game_root)?;
                proxy_install::preview_change(
                    operation,
                    &Control {
                        cancel: &AtomicBool::new(false),
                        progress: &|_, _| {},
                    },
                )
            })();
            let _ = tx.send(result);
        })?;
        self.message = None;
        self.check = Some(rx);
        Ok(())
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, game_root: &Path) {
        if let Some(job) = &self.job {
            let Some(result) = job.poll() else {
                job.draw(ui);
                return;
            };
            self.message = Some(match result {
                Ok(_) => {
                    "Proxy version changed. Check your proxy settings before playing.".to_owned()
                }
                Err(e) => format!("{e:#}"),
            });
            self.job = None;
        }
        if let Some(check) = &self.check {
            match check.try_recv() {
                Ok(Ok(plan)) => self.plan = Some(plan),
                Ok(Err(e)) => self.message = Some(format!("{e:#}")),
                Err(TryRecvError::Empty) => {
                    ui.label("Checking the installed executable…");
                    ui.ctx().request_repaint_after(Duration::from_millis(90));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.message = Some("Proxy check stopped.".into())
                }
            }
            self.check = None;
        }
        field(ui, "Managed folder", |ui| {
            match proxy_install::managed_directory() {
                Ok(dir) => {
                    let label = dir.display().to_string();
                    ui.add(egui::Label::new(&label).truncate())
                        .on_hover_text(label);
                }
                Err(e) => {
                    ui.colored_label(GOLD, e.to_string());
                }
            }
            ui.label(
                "Quit the proxy in the tray first. Standalone copies and settings stay untouched.",
            );
        });
        field(ui, "Latest verified", |ui| {
            ui.label(format!(
                "v{} · bundled release information",
                proxy_install::VERSION
            ));
            ui.add_enabled_ui(self.plan.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (label, op) in [
                        ("Review update", Operation::Update),
                        ("Review rollback", Operation::Rollback),
                    ] {
                        if ui.button(label).clicked()
                            && let Err(e) = self.check(op, game_root.to_owned())
                        {
                            self.message = Some(format!("{e:#}"));
                        }
                    }
                });
            });
        });
        if let Some(text) = &self.message {
            ui.colored_label(GOLD, text);
        }
        let Some(plan) = &self.plan else { return };
        let action = if plan.download_bytes() == 0 {
            "Restore previous version"
        } else {
            "Download and update"
        };
        let approved = confirmation(ui.ctx(), action, |ui| {
            ui.heading(format!(
                "Change proxy v{} to v{}?",
                plan.current(),
                plan.desired()
            ));
            ui.label(
                plan.destination()
                    .join(proxy_install::executable_name())
                    .display()
                    .to_string(),
            );
            if plan.download_bytes() == 0 {
                ui.label("Restore the verified local backup without a download.");
            } else {
                ui.label(format!(
                    "GitHub · eq-p99-tools/p99-login-proxy · {:.1} MB",
                    plan.download_bytes() as f64 / 1e6
                ));
            }
            ui.label("Only the executable changes. Setup keeps a verified backup and leaves the proxy stopped.");
            storage(ui, plan.budgets(), None);
        });
        if let Some(approved) = approved {
            let plan = self.plan.take().expect("reviewed change");
            if approved {
                let root = game_root.to_owned();
                match Job::spawn(move |control| {
                    outside_game(plan.destination(), &root)?;
                    let limit = if plan.download_bytes() == 0 {
                        0
                    } else {
                        transfers::load(&eq_install::transfer_settings_path()?)?
                            .max_download_mb_per_sec
                    };
                    proxy_install::apply_change(&plan, limit, control)
                }) {
                    Ok(job) => self.job = Some(job),
                    Err(e) => self.message = Some(format!("{e:#}")),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_during_a_check_drops_the_result_before_review() {
        let (tx, rx) = mpsc::channel();
        let mut state = Maintenance {
            check: Some(rx),
            ..Default::default()
        };
        assert!(state.busy());
        state.cancel();
        assert!(!state.busy());
        assert!(tx.send(Err(anyhow::anyhow!("late response"))).is_err());
    }
}
