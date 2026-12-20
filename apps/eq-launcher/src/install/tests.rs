use super::*;
use egui::Key::{self, Enter, Escape, Tab};
use std::{fs, time::Instant};

fn frame(ctx: &egui::Context, wizard: &mut Wizard, key: Option<Key>) {
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800., 785.),
        )),
        ..Default::default()
    };
    if let Some(key) = key {
        for pressed in [true, false] {
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }
    let mut output = ctx.run_ui(input, |ui| match wizard.draw(ui, false) {
        Action::Stay => (),
        Action::Installed(path) => assert_eq!(wizard.installed.as_ref(), Some(&path)),
        _ => panic!("Unexpected navigation"),
    });
    output.textures_delta.clear();
    assert!(!output.shapes.is_empty());
}

#[test]
fn opening_setup_and_choosing_a_parent_never_starts_a_download() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut wizard = Wizard::default();
    assert!(wizard.local_isos.is_none());
    assert!(wizard.preview().is_err());
    frame(&ctx, &mut wizard, None);
    frame(&ctx, &mut wizard, Some(Enter));
    assert!(wizard.plan.is_none() && wizard.worker.is_none());
    wizard.parent = Some(temp.path().canonicalize()?);
    frame(&ctx, &mut wizard, None);
    assert!(wizard.plan.is_none() && wizard.worker.is_none());
    assert!(wizard.installed.is_none());
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}

#[test]
fn download_limit_is_frozen_at_review_and_unreadable_preferences_block_network() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut wizard = Wizard {
        parent: Some(temp.path().canonicalize()?),
        saved: None,
        ..Default::default()
    };
    assert!(wizard.preview().is_err());
    wizard.saved = Some(Settings::default());
    wizard.limits.max_download_mb_per_sec = 60;
    let plan = match wizard.preview() {
        Ok(plan) => plan,
        Err(e) if e.to_string().contains("Insufficient disk space") => return Ok(()),
        Err(e) => return Err(e),
    };
    wizard.limits.max_download_mb_per_sec = 0;
    assert_eq!(plan.settings().bytes_per_second(), Some(60_000_000));
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}

#[test]
fn invalid_names_never_reach_confirmation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut wizard = Wizard {
        parent: Some(temp.path().canonicalize()?),
        ..Default::default()
    };
    for name in [
        "", ".", "..", "one/two", r"one\two", "C:drive", "AUX", "EQ.",
    ] {
        wizard.name = name.into();
        assert!(wizard.preview().is_err(), "accepted {name:?}");
    }
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}

// Preview is read-only. Make the destination stale before sending any input,
// so even a positive answer must fail the worker's first check, before I/O
// with the archive. No fixture needs a multi-gigabyte media file.
fn stale_dialog(keys: &[Key], approved: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let ctx = egui::Context::default();
    let mut wizard = Wizard {
        parent: Some(root.clone()),
        ..Default::default()
    };
    let plan = match wizard.preview() {
        Ok(plan) => plan,
        // A small CI volume cannot open a real installation plan.
        Err(err) if err.to_string().contains("Insufficient disk space") => {
            assert_eq!(fs::read_dir(&root)?.count(), 0);
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    let target = plan.destination().to_owned();
    assert!(!target.exists());
    wizard.plan = Some(plan);
    fs::create_dir(&target)?;
    let sentinel = target.join("local.ini");
    fs::write(&sentinel, "keep")?;

    frame(&ctx, &mut wizard, None);
    frame(&ctx, &mut wizard, None);
    for (i, key) in keys.iter().enumerate() {
        assert!(wizard.plan.is_some() && wizard.worker.is_none());
        frame(&ctx, &mut wizard, Some(*key));
        if i + 1 < keys.len() {
            frame(&ctx, &mut wizard, None);
        }
    }
    assert!(wizard.plan.is_none());
    if approved {
        let deadline = Instant::now() + Duration::from_secs(5);
        while wizard.worker.is_some() {
            assert!(
                Instant::now() < deadline,
                "destination recheck did not stop setup"
            );
            frame(&ctx, &mut wizard, None);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            wizard
                .message
                .as_deref()
                .is_some_and(|m| m.contains("Destination already exists"))
        );
    } else {
        assert!(wizard.worker.is_none() && wizard.message.is_none());
    }
    assert!(wizard.installed.is_none());
    assert_eq!(fs::read_to_string(sentinel)?, "keep");
    assert_eq!(fs::read_dir(&target)?.count(), 1);
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    Ok(())
}

#[test]
fn escape_and_enter_on_cancel_dismiss_without_starting_setup() -> Result<()> {
    stale_dialog(&[Escape], false)?;
    stale_dialog(&[Enter], false)
}

#[test]
fn moving_focus_and_approving_rechecks_the_destination_before_download() -> Result<()> {
    stale_dialog(&[Tab, Enter], true)
}

#[test]
#[ignore = "Requires EQ_TITANIUM_ISOS and enough space for a disposable full installation"]
fn offline_media_through_the_desktop_worker() -> Result<()> {
    let images = std::env::var_os("EQ_TITANIUM_ISOS").expect("missing ISO paths");
    let mut isos: Vec<_> = std::env::split_paths(&images).collect();
    assert_eq!(isos.len(), 5);
    isos.reverse();
    let lengths = || {
        isos.iter()
            .map(|p| fs::metadata(p).map(|m| m.len()))
            .collect::<std::io::Result<Vec<_>>>()
    };
    let before = lengths()?;
    let temp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut wizard = Wizard {
        parent: Some(temp.path().canonicalize()?),
        local_isos: Some(isos.clone()),
        ..Default::default()
    };
    wizard.plan = Some(wizard.preview()?);
    for key in [None, None, Some(Tab), None, Some(Enter)] {
        frame(&ctx, &mut wizard, key);
    }
    assert!(wizard.worker.is_some());
    let deadline = Instant::now() + Duration::from_secs(1800);
    while wizard.worker.is_some() {
        assert!(Instant::now() < deadline);
        frame(&ctx, &mut wizard, None);
        std::thread::sleep(Duration::from_millis(125));
    }
    assert!(wizard.message.is_none(), "{:?}", wizard.message);
    frame(&ctx, &mut wizard, None);
    let root = wizard.installed.expect("missing installation");
    let catalog = crate::Catalog::installed(&root)?.expect("installed file list");
    assert_eq!(catalog.selection()?.files.len(), titanium::FILE_COUNT);
    assert_eq!(lengths()?, before);
    assert_eq!(fs::read_dir(temp.path())?.count(), 1);
    Ok(())
}
