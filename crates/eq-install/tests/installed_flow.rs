//! Opt-in private trials. No credentials, public connections to game services or game execution.
use anyhow::Result;
use eq_install::{Control, proxy_install, sso};
use std::{env, path::PathBuf, sync::atomic::AtomicBool};

fn control() -> Control<'static> {
    static STOP: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &STOP,
        progress: &|_, _| {},
    }
}

#[test]
#[ignore = "Downloads the pinned public GitHub release to an isolated folder"]
fn github_package_to_first_setup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dest = temp.path().join("P99 Login Proxy");
    let plan = proxy_install::preview(&dest, None)?;
    assert!(!dest.exists());
    let exe = proxy_install::install(&plan, 60, &control())?;
    assert_eq!(exe, dest.join(proxy_install::executable_name()));
    assert_eq!(sso::validate(&exe)?.path(), exe);
    assert!(!dest.join("proxyconfig.ini").exists());
    assert!(proxy_install::install(&plan, 60, &control()).is_err());
    Ok(())
}

#[test]
#[ignore = "Requires a private copy of the matching proxy package"]
fn offline_package_to_first_setup() -> Result<()> {
    let zip = PathBuf::from(env::var_os("EQ_PROXY_PACKAGE").expect("missing proxy package"));
    let temp = tempfile::tempdir()?;
    let dest = temp.path().join("Proxy");
    let plan = proxy_install::preview(&dest, Some(&zip))?;
    let exe = proxy_install::install(&plan, 0, &control())?;
    assert_eq!(sso::validate(&exe)?.path(), exe);
    assert_eq!(proxy_install::existing(&dest, &control())?, Some(exe));
    assert!(zip.is_file());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "Needs private Titanium ZIP, local P99 v62 files and proxy release ZIP"]
fn full_scratch_through_play_preview() -> Result<()> {
    use eq_install::{State, manifest, play, scan, titanium};
    use std::fs;
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let root = home.join("New EQ installation");
    let path = |name: &str| PathBuf::from(env::var_os(name).expect("Missing test input"));
    let plan = titanium::preview(&root, titanium::Source::Zip(path("EQ_TITANIUM_ZIP")))?
        .with_p99(titanium::p99::Package::local(&path("EQ_P99_ZIP"))?)?;
    assert!(!root.exists());
    titanium::install(plan, &control(), &|stage| println!("{stage}"))?;
    let selected = manifest::resolve(&fs::read(root.join(titanium::INVENTORY))?, "titanium", &[])?;
    assert_eq!(selected.revision, "titanium-p99-v62");
    assert_eq!(selected.files.len(), titanium::FILE_COUNT + 1244);
    assert_eq!(
        selected
            .files
            .iter()
            .filter(|e| e.path.starts_with("Titanium.stock/"))
            .count(),
        349
    );
    assert!(!root.join("arena.eqg").exists());
    // Emulate proxy setup and playing without starting either application.
    fs::write(
        root.join("eqhost.txt"),
        "[LoginServer]\r\nHost=127.0.0.1:5998\r\n",
    )?;
    fs::write(
        root.join("eqclient.ini"),
        "[Defaults]\r\nWindowedMode=TRUE\r\n",
    )?;
    fs::write(root.join("UI_Sample_Blue.ini"), "[ChatWindow]\r\n")?;
    let results = scan::inspect(&root, &selected, &control())?;
    assert!(results.findings.iter().all(|f| matches!(
        f.state,
        State::Verified | State::Unexpected | State::Excluded
    )));
    assert_eq!(
        results
            .findings
            .iter()
            .filter(|f| f.state == State::Verified)
            .count(),
        selected
            .files
            .iter()
            .filter(|e| !scan::local_setting(&e.path))
            .count()
    );
    for path in ["eqhost.txt", "eqclient.ini", "UI_Sample_Blue.ini"] {
        assert!(
            results
                .findings
                .iter()
                .any(|f| f.path.eq_ignore_ascii_case(path)
                    && f.state == State::Excluded
                    && f.actual.is_none())
        );
    }
    let package = proxy_install::preview(&home.join("SSO"), Some(&path("EQ_PROXY_PACKAGE")))?;
    let exe = proxy_install::install(&package, 0, &control())?;
    assert!(sso::inspect(&exe, &root).is_err());
    // Emulate first-time setup. Do not start either downloaded program.
    fs::write(
        exe.with_file_name("proxyconfig.ini"),
        format!(
            "[DEFAULT]\neq_directory = {}\nlaunch_startup = false\n",
            root.display()
        ),
    )?;
    let settings = sso::inspect(&exe, &root)?;
    settings.check_sso()?;
    assert!(!settings.launch_startup);
    let plan = play::preview(&root, None)?;
    assert_eq!(plan.executable(), root.join("eqgame.exe"));
    assert_eq!(plan.args(), ["patchme"]);
    Ok(())
}
