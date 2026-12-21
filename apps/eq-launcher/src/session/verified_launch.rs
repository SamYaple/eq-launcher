//! Reading the active Titanium archives and their originals can take several
//! seconds. Keep Play responsive and cancel before spawn if the session closes.
use super::{Child, Result, Ui, egui, play};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

pub(super) struct Pending {
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize)>>,
    result: mpsc::Receiver<Result<Child>>,
}

impl Pending {
    pub(super) fn start(plan: play::Plan) -> Result<Self> {
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0)));
        let flag = cancel.clone();
        let state = progress.clone();
        std::thread::Builder::new()
            .name("verify-graphics".into())
            .spawn(move || {
                let control = eq_install::Control {
                    cancel: &flag,
                    progress: &|n, total| *state.lock().unwrap() = (n, total),
                };
                let _ = tx.send(play::launch_with_control(&plan, &control));
            })?;
        Ok(Self {
            cancel,
            progress,
            result,
        })
    }

    pub(super) fn poll(&self, ctx: &egui::Context) -> Option<Result<Child>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(80));
                None
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("Graphics verification stopped.")))
            }
        }
    }

    pub(super) fn draw(&self, ui: &mut Ui) {
        let (n, total) = *self.progress.lock().unwrap();
        let cancelled = self.cancel.load(Ordering::Relaxed);
        ui.horizontal(|ui| {
            ui.label(if cancelled {
                "Cancelling launch"
            } else {
                "Checking original graphics before launch"
            });
            if ui
                .add_enabled(!cancelled, egui::Button::new("Cancel"))
                .clicked()
            {
                self.cancel.store(true, Ordering::Relaxed);
            }
        });
        if total != 0 {
            ui.add(egui::ProgressBar::new(n as f32 / total as f32).show_percentage());
        } else {
            ui.spinner();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
