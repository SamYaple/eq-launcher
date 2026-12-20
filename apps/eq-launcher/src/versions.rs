//! Optional application checks stay separate from game integrity and never
//! delay file review, require a download of an executable, or schedule a repair.
use crate::view::{GOLD, MINT, MUTED};
use anyhow::Result;
use eframe::egui::{Color32, Ui};
use eq_install::{Control, ma_update, proxy_install};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

type Observed = Result<Option<(String, Option<String>)>>;

fn describe(name: &str, result: Observed) -> Option<(Color32, String)> {
    Some(match result {
        Ok(None) => return None,
        Err(_) => (
            GOLD,
            format!("{name}  ·  Couldn’t verify the installed version"),
        ),
        Ok(Some((installed, None))) => (
            MUTED,
            format!("{name} {installed}  ·  Update check unavailable"),
        ),
        Ok(Some((installed, Some(latest)))) if installed == latest => {
            (MINT, format!("{name} {installed}  ·  Up to date"))
        }
        Ok(Some((installed, Some(latest)))) => {
            (GOLD, format!("{name} {installed}  ·  {latest} available"))
        }
    })
}

type Lines = Vec<(Color32, String)>;
pub struct Check {
    stop: Arc<AtomicBool>,
    pending: Option<thread::JoinHandle<Lines>>,
    lines: Lines,
}

impl Check {
    pub fn start(root: PathBuf, manual: Option<PathBuf>, downloads: crate::job::Downloads) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let pending = thread::Builder::new()
            .name("installed-program-versions".into())
            .spawn(move || {
                let control = Control {
                    cancel: &cancel,
                    progress: &|_, _| {},
                };
                let mut lines = Lines::new();
                if downloads.proxy && crate::proxy_setup::SUPPORTED {
                    lines.extend(describe(
                        "P99 Login Proxy",
                        proxy_install::check_version(&root, &control),
                    ));
                }
                if downloads.ma && ma_update::configured() && !cancel.load(Ordering::Relaxed) {
                    if let Some(path) = manual {
                        lines.extend(describe(
                            "Local MA Client",
                            ma_update::check_local_version(&path, &control),
                        ));
                    }
                    lines.extend(describe("MA Client", ma_update::check_version(&control)));
                }
                lines
            })
            .ok();
        let lines = if pending.is_none() {
            unavailable()
        } else {
            Lines::new()
        };
        Self {
            stop,
            pending,
            lines,
        }
    }

    pub fn draw(&mut self, ui: &mut Ui) {
        if let Some(task) = &self.pending {
            if !task.is_finished() {
                ui.colored_label(MUTED, "Checking installed program versions");
                ui.ctx().request_repaint_after(Duration::from_millis(150));
                return;
            }
            self.lines = self
                .pending
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| unavailable());
        }
        for (color, label) in &self.lines {
            ui.colored_label(*color, label);
        }
    }
}
fn unavailable() -> Lines {
    vec![(MUTED, "Program version checks unavailable".into())]
}
impl Drop for Check {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_versions_are_hidden_and_offline_is_not_up_to_date() {
        assert!(describe("MA Client", Ok(None)).is_none());
        let show = |latest: Option<&str>| {
            describe(
                "MA Client",
                Ok(Some(("0.1.0".into(), latest.map(str::to_owned)))),
            )
            .unwrap()
        };
        assert_eq!(show(None).0, MUTED);
        assert_eq!(show(Some("0.1.0")).0, MINT);
        assert_eq!(show(Some("0.2.0")).1, "MA Client 0.1.0  ·  0.2.0 available");
        let (color, text) =
            describe("P99 Login Proxy", Err(anyhow::anyhow!("private path"))).unwrap();
        assert_eq!(color, GOLD);
        assert!(!text.contains("private path"));
    }
}
