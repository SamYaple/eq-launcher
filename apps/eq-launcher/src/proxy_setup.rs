//! The proxy auto-detects the game beside its executable.
//! The proxy owns setup, login, and its updates.
use anyhow::{Context, Result, ensure};
use eframe::egui::{self, Ui};
use eq_install::{Control, proxy_install, sso, transfers};
use std::{
    path::{Path, PathBuf},
    process::Child,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, TryRecvError},
    },
    time::Duration,
};

pub const SUPPORTED: bool = cfg!(all(
    target_arch = "x86_64",
    any(windows, target_os = "linux")
));

fn destination(game: &Path) -> Result<PathBuf> {
    ensure!(!game.as_os_str().is_empty(), "Choose an existing EQ folder");
    let folder = eq_install::space::existing_directory(game)?;
    ensure!(
        folder
            .join("eqgame.exe")
            .symlink_metadata()
            .is_ok_and(|file| file.is_file()),
        "Choose the EQ folder containing eqgame.exe so the proxy can find your game."
    );
    Ok(folder)
}

fn prepare(game: &Path, preferences: Result<PathBuf>, control: &Control<'_>) -> Result<PathBuf> {
    let folder = destination(game)?;
    if let Ok(Some(exe)) = proxy_install::existing(&folder, control) {
        return Ok(exe);
    }
    let limit = preferences
        .and_then(|path| transfers::load(&path))
        .context("Cannot read the saved download limit. Check transfer settings.")?
        .max_download_mb_per_sec;
    proxy_install::managed(&folder, limit, control)
}
pub(super) struct Job {
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicUsize>,
    result: mpsc::Receiver<Result<Option<Child>>>,
}

impl Job {
    pub(super) fn managed(game_root: PathBuf) -> Result<Self> {
        Self::spawn(move |control| {
            let exe = prepare(&game_root, eq_install::transfer_settings_path(), control)?;
            sso::start_managed(&exe, true, control)
        })
    }

    fn spawn(
        run: impl FnOnce(&Control<'_>) -> Result<Option<Child>> + Send + 'static,
    ) -> Result<Self> {
        let (send, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let percent = Arc::new(AtomicUsize::new(0));
        let progress = percent.clone();
        std::thread::Builder::new().spawn(move || {
            let _ = send.send(run(&Control {
                cancel: &stop,
                progress: &|done, total| {
                    progress.store(done.saturating_mul(100) / total.max(1), Ordering::Relaxed);
                },
            }));
        })?;
        Ok(Self {
            cancel,
            percent,
            result,
        })
    }

    pub(super) fn poll(&self) -> Option<Result<Option<Child>>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("Proxy installer stopped unexpectedly")))
            }
        }
    }

    pub(super) fn draw(&self, ui: &mut Ui) {
        ui.label("Starting P99 Login Proxy…");
        let fraction = self.percent.load(Ordering::Relaxed) as f32 / 100.;
        ui.add(egui::ProgressBar::new(fraction).show_percentage());
        if self.cancel.load(Ordering::Relaxed) {
            ui.label("Cancelling…");
        } else if ui.button("Cancel").clicked() {
            self.cancel.store(true, Ordering::Relaxed);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installs_only_under_selected_game_and_honors_transfer_errors() -> Result<()> {
        let root = tempfile::tempdir()?;
        let game = root.path().join("Game");
        assert!(destination(&game).is_err());
        std::fs::create_dir(&game)?;
        assert!(destination(&game).is_err());
        std::fs::write(game.join("eqgame.exe"), b"fixture")?;
        let folder = destination(&game)?;
        assert_eq!(folder, game);
        let control = Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        };
        let failure =
            prepare(&game, Err(anyhow::anyhow!("invalid preferences")), &control).unwrap_err();
        assert!(failure.to_string().contains("download limit"));
        assert_eq!(std::fs::read_dir(&folder)?.count(), 1);
        Ok(())
    }
}
