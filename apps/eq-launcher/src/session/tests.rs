//! Exercise the actual handoffs with copies of a harmless recorder.
//! Only the approval modal is pumped between decisions. Poll process exits
//! explicitly after collecting the children so fast recorders are deterministic.
use super::*;
use egui::Key::{Enter, Tab};
use std::{fs, process::Command};

#[test]
fn proxy_toggle_preserves_play_layout_and_never_launches() {
    let ctx = egui::Context::default();
    theme(&ctx);
    let mut session = Session::default();
    let frame = |s: &mut Session, checked| {
        s.use_sso = checked;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(545.);
            assert_eq!(s.draw(ui, "Not checked", true, None), Action::Stay);
        });
        out.textures_delta.clear();
        let find = |label: &str| {
            out.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        for obsolete in [
            "Choose proxy",
            "Install proxy",
            "Review launch",
            "Offline zone viewer",
            "Project 1999 via proxy",
            "Set up proxy and confirm readiness",
            "Sign in to Project 1999 in the game",
            "Use this installation’s login settings",
        ] {
            assert!(find(obsolete).is_none());
        }
        let settings = find("Proxy settings");
        assert_eq!(settings.is_some(), checked);
        if let Some(link) = settings {
            let checkbox = find("Use P99 Login Proxy").unwrap();
            assert!(link.left() > checkbox.right());
            assert!((link.center().y - checkbox.center().y).abs() < 2.);
        }
        [
            "Verify files",
            "Titanium Client",
            "MA Client",
            "Use P99 Login Proxy",
            "Launch EQ",
        ]
        .map(|label| find(label).unwrap_or_else(|| panic!("Missing {label}")))
    };
    let before = frame(&mut session, false);
    assert_eq!(before, frame(&mut session, true));
    session.ready = true;
    assert_eq!(before, frame(&mut session, true));
    assert_eq!(before, frame(&mut session, false));
    assert!(session.game.is_none() && session.proxy_child.is_none());
}

#[test]
fn inline_proxy_settings_reopens_controls_without_starting_a_process() {
    let ctx = egui::Context::default();
    theme(&ctx);
    let mut session = Session {
        use_sso: true,
        proxy: Some("fixture.exe".into()),
        ..Default::default()
    };
    let mut draw = |events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                assert_eq!(session.draw(ui, "Not checked", true, None), Action::Stay);
            },
        );
        out.textures_delta.clear();
        out
    };
    let pos = draw(vec![])
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Proxy settings" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("proxy link");
    let mut events = vec![egui::Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }));
    draw(events);
    assert!(session.proxy_dialog && !session.ready && session.managed.is_none());
    assert!(session.game.is_none() && session.proxy_child.is_none());
}

#[test]
fn resume_shows_play_without_restoring_readiness_or_starting_a_launch() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut session = Session::default();
    session.resume(root.path());
    session.ready = true;
    session.resume(root.path());
    assert!(session.visible && !session.ready);
    assert_eq!(session.root(), root.path());
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.set_width(545.);
        assert_eq!(
            session.draw(ui, "Not checked yet", false, None),
            Action::Stay
        );
    });
    output.textures_delta.clear();
    assert!(!session.active() && session.review.is_none() && session.proxy_child.is_none());
    assert_eq!(fs::read_dir(root.path())?.count(), 0);
    Ok(())
}

struct Fixture {
    _temp: tempfile::TempDir,
    session: Session,
    config: PathBuf,
    proxy: PathBuf,
    client: PathBuf,
}

impl Fixture {
    fn new(startup: bool) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("EQ game files");
        let portable = temp.path().join("Proxy files");
        fs::create_dir(&root)?;
        fs::create_dir(&portable)?;
        let source = temp.path().join("recorder.rs");
        fs::write(
            &source,
            r#"
use std::{env, fs::OpenOptions, io::Write};
fn main() {
    let log = env::current_exe().unwrap().with_extension("calls");
    let mut output = OpenOptions::new().create(true).append(true).open(log).unwrap();
    let cwd = env::current_dir().unwrap().canonicalize().unwrap();
    let args: Vec<_> = env::args_os().skip(1).collect();
    writeln!(output, "{}\t{:?}", cwd.display(), args).unwrap();
}
"#,
        )?;
        let client = temp.path().join("Test Rust client.exe");
        let proxy = portable.join(if cfg!(windows) {
            "P99LoginProxy.exe"
        } else {
            "P99LoginProxy.AppImage"
        });
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        assert!(
            Command::new(rustc)
                .arg(&source)
                .arg("-o")
                .arg(&client)
                .status()?
                .success()
        );
        fs::copy(&client, &proxy)?;
        fs::copy(&client, root.join("eqgame.exe"))?;
        fs::write(
            root.join("eqhost.txt"),
            "[LoginServer]\nHost=127.0.0.1:6998\n",
        )?;
        let session = Session {
            root,
            native: None,
            use_sso: true,
            proxy: Some(proxy.clone()),
            ..Default::default()
        };
        let fixture = Self {
            _temp: temp,
            session,
            config: portable.join("proxyconfig.ini"),
            proxy,
            client,
        };
        fixture.configure(startup)?;
        Ok(fixture)
    }

    fn configure(&self, startup: bool) -> Result<()> {
        fs::write(
            &self.config,
            format!(
                "[DEFAULT]\neq_directory={}\nproxy_enabled=true\nlisten_host=127.0.0.1\nlisten_port=6998\nproxy_only=false\nlaunch_startup={startup}\nlaunch_admin=false\n",
                self.session.root.display()
            ),
        )?;
        Ok(())
    }
}

fn confirm(session: &mut Session, approve: bool) {
    let ctx = egui::Context::default();
    let mut keys = vec![None, None];
    if approve {
        keys.extend([Some(Tab), None]);
    }
    keys.push(Some(Enter));
    for key in keys {
        assert!(session.review.is_some());
        let mut input = egui::RawInput::default();
        if let Some(key) = key {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    pressed,
                    physical_key: None,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let mut output = ctx.run_ui(input, |_| session.confirm(&ctx));
        output.textures_delta.clear();
    }
    assert!(session.review.is_none());
}

fn one_call(exe: &Path, cwd: &Path, args: &[&std::ffi::OsStr]) -> Result<()> {
    assert_eq!(
        fs::read_to_string(exe.with_extension("calls"))?,
        format!("{}\t{args:?}\n", cwd.canonicalize()?.display())
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn background_then_explicit_readiness_and_direct_launch() -> Result<()> {
    let mut f = Fixture::new(false)?;
    let s = &mut f.session;
    s.ask(s.preview_background());
    confirm(s, true);
    assert!(s.proxy_child.is_some() && s.game.is_none() && !s.ready);
    assert!(s.preview_background().is_err());
    assert!(s.preview_game().is_err());

    let original = s.root.join("eqgame.exe");
    s.ready = true;
    assert!(s.game.is_none() && !original.with_extension("calls").exists());
    s.launch_game()?;
    assert!(s.active() && !s.ready);
    let pid = s.game.as_ref().unwrap().id();
    assert!(s.launch_game().is_err());
    assert_eq!(s.game.as_ref().unwrap().id(), pid);
    assert!(s.preview_game().is_err() && s.preview_background().is_err());

    assert!(s.proxy_child.as_mut().unwrap().wait()?.success());
    assert!(s.game.as_mut().unwrap().wait()?.success());
    s.poll(&egui::Context::default());
    assert!(!s.active() && s.proxy_child.is_none());
    one_call(
        &f.proxy,
        f.proxy.parent().unwrap(),
        &["--background".as_ref()],
    )?;
    one_call(&original, &s.root, &["patchme".as_ref()])
}

#[test]
fn startup_handoff_blocks_duplicate_play_even_after_proxy_exit() -> Result<()> {
    let mut f = Fixture::new(true)?;
    let s = &mut f.session;
    let original = s.root.join("eqgame.exe");
    s.native = Some(f.client.clone());
    assert!(
        s.preview_background().is_err(),
        "Auto-start conflicts with the MA Client"
    );
    s.native = None;
    s.ask(s.preview_background());
    confirm(s, true);
    assert!(s.handoff && s.active() && s.game.is_none());
    assert!(s.proxy_child.as_mut().unwrap().wait()?.success());
    s.poll(&egui::Context::default());
    assert!(s.proxy_child.is_none() && s.active());
    s.ready = true;
    assert!(s.preview_game().is_err() && s.preview_background().is_err());
    assert!(!original.with_extension("calls").exists());
    assert!(!f.client.with_extension("calls").exists());
    one_call(
        &f.proxy,
        f.proxy.parent().unwrap(),
        &["--background".as_ref()],
    )
}

#[test]
fn changed_proxy_settings_invalidate_background_approval() -> Result<()> {
    let mut f = Fixture::new(false)?;
    f.session.ask(f.session.preview_background());
    f.configure(true)?;
    assert!(f.session.answer(true).is_err());
    assert!(f.session.review.is_none() && f.session.proxy_child.is_none());

    assert!(!f.proxy.with_extension("calls").exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn changed_route_or_settings_prevents_original_game_launch() -> Result<()> {
    let mut f = Fixture::new(false)?;
    f.session.ready = true;
    let (plan, settings) = f.session.preview_game()?;
    f.configure(true)?;
    assert!(f.session.start_game(plan, settings).is_err());
    assert!(f.session.review.is_none() && f.session.game.is_none());
    f.configure(false)?;
    f.session.ready = true;
    let (plan, settings) = f.session.preview_game()?;
    fs::write(
        f.session.root.join("eqhost.txt"),
        "[LoginServer]\nHost=127.0.0.1:6999\n",
    )?;
    assert!(f.session.start_game(plan, settings).is_err());
    assert!(f.session.review.is_none() && f.session.game.is_none());
    f.session.ready = true;
    assert!(f.session.preview_game().is_err());
    assert!(!f.session.root.join("eqgame.calls").exists());
    assert!(!f.proxy.with_extension("calls").exists());
    assert!(!f.client.with_extension("calls").exists());
    Ok(())
}

#[test]
fn rust_client_launch_is_a_separate_non_sso_decision() -> Result<()> {
    let mut f = Fixture::new(false)?;
    let s = &mut f.session;
    s.native = Some(f.client.clone());
    s.ready = true;
    let (plan, _) = s.preview_game()?;
    assert_eq!(
        plan.native_mode(),
        Some(play::NativeMode::Proxy("127.0.0.1:6998".parse()?))
    );
    s.use_sso = false;
    s.ready = false;
    let (plan, _) = s.preview_game()?;
    assert_eq!(plan.native_mode(), Some(play::NativeMode::P99));
    assert!(s.game.is_none());
    s.launch_game()?;
    assert!(s.game.as_mut().unwrap().wait()?.success());
    s.poll(&egui::Context::default());
    assert!(!s.active() && s.proxy_child.is_none());
    assert!(!f.proxy.with_extension("calls").exists());
    one_call(
        &f.client,
        &s.root,
        &["--eq-dir".as_ref(), s.root.as_os_str()],
    )
}
