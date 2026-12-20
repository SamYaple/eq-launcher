use anyhow::Result;
use eq_install::{
    Control, Report, Selection,
    manifest::TextureChange,
    repair::{self, graphics},
    scan,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

pub enum Request {
    Scan,
    PreviewTorrent(crate::torrents::Bundle),
    ApplyTorrent(Box<crate::torrents::Preview>),
    Preview(PathBuf),
    Apply(repair::Plan),
    PreviewGraphics(Option<PathBuf>, Vec<TextureChange>),
    ApplyGraphics(graphics::Plan),
}

#[derive(Debug)]
pub enum Outcome {
    Inventory(Box<crate::torrents::Bundle>),
    Torrent(Box<crate::torrents::Preview>),
    Scanned(Report, usize),
    Preview(repair::Plan),
    Graphics(graphics::Plan),
    GraphicsApplied(Report, usize),
}

impl Request {
    pub fn label(&self) -> &'static str {
        match self {
            Self::PreviewTorrent(_) => "Checking files and free space",
            Self::ApplyTorrent(_) => "Downloading from peers",
            Self::Scan => "Checking installation",
            Self::Preview(_) => "Checking source files",
            Self::Apply(_) => "Repairing files and checking installation",
            Self::PreviewGraphics(..) => "Checking textures, saved originals and packs",
            Self::ApplyGraphics(_) => "Switching graphics and checking installation",
        }
    }

    fn run(
        self,
        root: PathBuf,
        selection: Selection,
        control: &Control<'_>,
        include_damaged: bool,
    ) -> Result<Outcome> {
        let added = match self {
            Self::PreviewTorrent(bundle) => {
                let staging = eq_install::config_dir()?.join("staging");
                return Ok(Outcome::Torrent(Box::new(bundle.preview(
                    &root,
                    &staging,
                    &selection,
                    control,
                    include_damaged,
                )?)));
            }
            Self::ApplyTorrent(preview) => preview.apply(control)?,
            Self::PreviewGraphics(source, files) => {
                return Ok(Outcome::Graphics(graphics::preview(
                    &root,
                    source.as_deref(),
                    &files,
                    control,
                )?));
            }
            Self::ApplyGraphics(plan) => {
                let count = graphics::apply(&plan, control)?;
                return Ok(Outcome::GraphicsApplied(
                    scan::inspect(&root, &selection, control)?,
                    count,
                ));
            }
            Self::Preview(source) => {
                let path =
                    crate::review::repair_config(crate::review::config_path(), include_damaged)?;
                let preview = if include_damaged {
                    repair::preview_with_replacements
                } else {
                    repair::preview_with_exceptions
                };
                return Ok(Outcome::Preview(preview(
                    &root,
                    &source,
                    &selection,
                    control,
                    path.as_deref(),
                )?));
            }
            Self::Apply(plan) => repair::apply(&plan, control)?,
            Self::Scan => 0,
        };
        Ok(Outcome::Scanned(
            scan::inspect(&root, &selection, control)?,
            added,
        ))
    }
}

pub struct Job {
    pub label: &'static str,
    pub download_bytes: Option<usize>,
    cancel: Arc<AtomicBool>,
    progress: Arc<std::sync::Mutex<(usize, usize)>>,
    pub result: mpsc::Receiver<Result<(Outcome, Vec<String>)>>,
}

impl Job {
    pub fn inventory() -> Self {
        Self::spawn("Checking signed file lists", None, |control| {
            let release = eq_install::trust::data::refresh(control)?;
            Ok((
                Outcome::Inventory(Box::new(crate::torrents::Bundle::signed(release))),
                Vec::new(),
            ))
        })
    }

    pub fn start(
        request: Request,
        root: PathBuf,
        selection: Selection,
        include_damaged: bool,
        approved: Option<crate::torrents::Bundle>,
    ) -> Self {
        let label = request.label();
        let download_bytes = match &request {
            Request::ApplyTorrent(preview) => usize::try_from(preview.plan.bytes()).ok(),
            _ => None,
        };
        Self::spawn(label, download_bytes, move |control| {
            if let Some(bundle) = approved {
                bundle.recheck(control)?;
            }
            let outcome = request.run(root.clone(), selection, control, include_damaged)?;
            let unfinished = repair::pending_with_control(&root, control)?;
            Ok((outcome, unfinished))
        })
    }

    fn spawn(
        label: &'static str,
        download_bytes: Option<usize>,
        task: impl FnOnce(&Control<'_>) -> Result<(Outcome, Vec<String>)> + Send + 'static,
    ) -> Self {
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(std::sync::Mutex::new((0, 0)));
        let state = progress.clone();
        let flag = cancel.clone();
        thread::spawn(move || {
            let control = Control {
                cancel: &flag,
                progress: &|n, total| {
                    *state.lock().unwrap() = (n, total);
                },
            };
            let _ = tx.send(task(&control));
        });
        Self {
            label,
            download_bytes,
            cancel,
            progress,
            result,
        }
    }

    pub fn progress(&self) -> (usize, usize) {
        *self.progress.lock().unwrap()
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}
