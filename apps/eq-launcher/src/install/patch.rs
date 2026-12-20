//! Hold the reviewed P99 bytes with this plan. The installer still needs
//! a separate approval and never refetches the archive after approval.
use super::*;
use anyhow::Context;
use std::sync::atomic::AtomicUsize;

pub(super) struct Review {
    stop: Arc<AtomicBool>,
    bytes: Arc<AtomicUsize>,
    total: u64,
    result: mpsc::Receiver<Result<Plan>>,
}

impl Drop for Review {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Review {
    pub(super) fn start(plan: Plan, release: eq_install::manifest::P99Release) -> Result<Self> {
        release.validate()?;
        let total = release.size;
        let (tx, result) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let bytes = Arc::new(AtomicUsize::new(0));
        let cancel = stop.clone();
        let count = bytes.clone();
        std::thread::Builder::new().spawn(move || {
            let prepare = || -> Result<Plan> {
                let control = Control {
                    cancel: &cancel,
                    progress: &|n, _| count.store(n, Ordering::Relaxed),
                };
                let dir = plan
                    .destination()
                    .parent()
                    .context("Missing install folder")?;
                let package = titanium::p99::check(dir, None, &release, plan.settings(), &control)?
                    .context("No P99 package available")?;
                plan.with_p99(package)
            };
            let _ = tx.send(prepare());
        })?;
        Ok(Self {
            stop,
            bytes,
            total,
            result,
        })
    }

    pub(super) fn poll(&mut self, ui: &mut Ui) -> Option<Result<Plan>> {
        ui.label("Preparing P99 files for review");
        let mib = self.bytes.load(Ordering::Relaxed) as f32 / 1048576.;
        let total = self.total as f32 / 1048576.;
        ui.add(egui::ProgressBar::new(mib / total).text(format!("{mib:.1} / {total:.1} MiB")));
        if ui.button("Cancel").clicked() {
            return Some(Err(anyhow::anyhow!("Review cancelled.")));
        }
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                None
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("P99 check interrupted.")))
            }
        }
    }
}
