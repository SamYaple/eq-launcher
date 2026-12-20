use super::*;
use tempfile::{TempDir, tempdir};

// Keep legacy INI checks isolated from the actual per-user Mac config.
#[cfg(target_os = "macos")]
fn inspect(exe: &Path, target: &Path) -> Result<Settings> {
    inspect_at(exe, target, &directory(exe)?.join("proxyconfig.ini"))
}

#[cfg(target_os = "macos")]
fn check_route(exe: &Path, target: &Path) -> Result<()> {
    check_route_at(exe, target, &directory(exe)?.join("proxyconfig.ini"))
}

#[test]
fn mac_bundle_uses_exact_executable_and_shared_application_support() -> Result<()> {
    let root = tempdir()?;
    let base = root.path().canonicalize()?;
    let app = base.join(MAC_EXE);
    assert_eq!(mac_directory(&app)?, base);
    for wrong in [
        "P99LoginProxy",
        "Other.app/Contents/MacOS/P99LoginProxy",
        "P99 Login Proxy.app/Contents/Resources/P99LoginProxy",
        "P99 Login Proxy.app/Contents/MacOS/P99LoginProxy.AppImage",
    ] {
        assert!(mac_directory(&base.join(wrong)).is_err());
    }
    assert_eq!(
        mac_config(&base),
        base.join("Library/Application Support/P99LoginProxy/proxyconfig.ini")
    );
    assert!(mac_header([0xca, 0xfe, 0xba, 0xbe]));
    assert!(mac_header([0xcf, 0xfa, 0xed, 0xfe]));
    assert!(!mac_header(*b"\x7fELF"));
    Ok(())
}

struct Fixture {
    root: TempDir,
    exe: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempdir()?;
        let base = root.path().canonicalize()?;
        let target = base.join("Selected EQ");
        fs::create_dir(&target)?;
        let exe = base.join(if cfg!(target_os = "macos") {
            MAC_EXE
        } else if cfg!(windows) {
            "P99LoginProxy-2.0.1.exe"
        } else {
            "P99LoginProxy-2.0.1-x86_64.AppImage"
        });
        // Header-shaped fixtures only. Never start a proxy or game here.
        fs::create_dir_all(exe.parent().unwrap())?;
        fs::write(
            &exe,
            if cfg!(target_os = "macos") {
                b"\xca\xfe\xba\xbe0"
            } else if cfg!(windows) {
                b"MZ000"
            } else {
                b"\x7fELF0"
            },
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self { root, exe, target })
    }

    fn config(&self, text: &str) -> Result<()> {
        fs::write(self.root.path().join("proxyconfig.ini"), text)?;
        Ok(())
    }

    fn setup(&self, text: &str) -> Result<Settings> {
        self.config(&format!(
            "[DEFAULT]\r\neq_directory = {}\r\n{text}",
            self.target.display()
        ))?;
        inspect(&self.exe, &self.target)
    }

    fn background(&self, settings: &Settings) -> Result<Command> {
        background_command(
            &self.exe,
            &self.target,
            settings,
            &directory(&self.exe)?.join("proxyconfig.ini"),
        )
    }
}

#[test]
fn first_setup_is_only_a_user_approved_foreground_handoff() -> Result<()> {
    let f = Fixture::new()?;
    assert!(inspect(&f.exe, &f.target).is_err());
    let approved = validate(&f.exe)?;
    assert_eq!(approved.path(), f.exe);
    let cmd = foreground_command(&approved)?;
    assert_eq!(cmd.get_program(), f.exe);
    assert_eq!(
        cmd.get_current_dir(),
        Some(f.root.path().canonicalize()?.as_path())
    );
    assert_eq!(cmd.get_args().len(), 0);
    assert!(!f.root.path().join("proxyconfig.ini").exists());
    Ok(())
}

#[test]
fn only_public_launch_options_reach_the_decision_and_command() -> Result<()> {
    let f = Fixture::new()?;
    let ini = format!(
        "; portable configuration\r\n[DEFAULT]\r\neq_directory = {}\r\nproxy_enabled = yes\r\nproxy_only = OFF\r\nlaunch_admin = 0\r\nlaunch_startup = False\r\nuser_api_token = private-marker\r\n[api_tokens]\r\nlaunch_startup = True\r\n[encryption]\r\nkey = private-marker\r\n",
        f.target.display()
    );
    f.config(&ini)?;
    let settings = inspect(&f.exe, &f.target)?;
    settings.check_sso()?;
    assert!(!settings.launch_startup && !settings.launch_admin);
    assert!(!format!("{settings:?}").contains("private-marker"));
    let cmd = f.background(&settings)?;
    assert_eq!(cmd.get_program(), f.exe);
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--background"]);
    assert_eq!(
        fs::read_to_string(f.root.path().join("proxyconfig.ini"))?,
        ini
    );
    Ok(())
}

#[test]
fn portable_defaults_and_active_client_match_proxy() -> Result<()> {
    let f = Fixture::new()?;
    let default = f.setup("")?;
    default.check_sso()?;
    assert!(!default.launch_startup && default.launch_admin);
    f.config(&format!(
        "eq_directory={}\nlaunch_startup=on\n",
        f.target.display()
    ))?;
    let automatic = inspect(&f.exe, &f.target)?;
    assert!(automatic.launch_startup);
    assert!(f.background(&automatic).is_err());
    fs::write(f.target.join("eqgame.exe"), "dummy")?;
    assert_eq!(f.background(&automatic)?.get_args().len(), 1);
    Ok(())
}

#[test]
fn wrong_or_missing_primary_directory_and_disabled_sso_block_background() -> Result<()> {
    let f = Fixture::new()?;
    for primary in [
        String::new(),
        "relative".into(),
        f.root.path().display().to_string(),
    ] {
        f.config(&format!(
            "[DEFAULT]\neq_directory={primary}\neq_secondary_directory={}\n",
            f.target.display()
        ))?;
        let settings = inspect(&f.exe, &f.target)?;
        assert!(!settings.matches_target);
        assert!(f.background(&settings).is_err());
    }
    for option in ["proxy_enabled=no", "proxy_only=1"] {
        let settings = f.setup(option)?;
        assert!(settings.check_sso().is_err());
        assert!(f.background(&settings).is_err());
    }
    Ok(())
}

#[test]
fn ambiguous_config_is_rejected_without_exposing_values() -> Result<()> {
    let f = Fixture::new()?;
    for text in [
        "launch_startup=private-marker",
        "launch_startup=true\nlaunch_startup=false",
        "eq_directory=",
        "[DEFAULT]\nlaunch_startup=true",
        "launch_startup:true",
        "Launch_Startup=yes",
        "unknown=\"value\n[other]\nlaunch_startup=yes",
        "[default]",
        "proxy_only=false\rlaunch_startup=true",
    ] {
        let error = f.setup(text).unwrap_err();
        assert!(!format!("{error:#}").contains("private-marker"));
    }
    f.config(&"x".repeat(1024 * 1024 + 1))?;
    assert!(inspect(&f.exe, &f.target).is_err());
    Ok(())
}

#[test]
fn reviewed_settings_cannot_authorize_another_program_directory_or_launch_mode() -> Result<()> {
    let f = Fixture::new()?;
    fs::write(f.target.join("eqgame.exe"), "dummy")?;
    let approved = f.setup("launch_startup=false")?;
    f.setup("launch_startup=true")?;
    assert!(f.background(&approved).is_err());
    f.setup("launch_admin=false")?;
    assert!(f.background(&approved).is_err());
    let other = Fixture::new()?;
    other.setup("")?;
    assert!(other.background(&approved).is_err());
    f.setup("")?;
    let exe = validate(&f.exe)?;
    let mut changed = fs::read(&f.exe)?;
    changed[4] = b'1';
    fs::write(&f.exe, changed)?;
    assert!(foreground_command(&exe).is_err());
    assert!(f.background(&approved).is_err());
    Ok(())
}

#[test]
fn reject_other_programs_and_invalid_executables() -> Result<()> {
    let f = Fixture::new()?;
    let game = f.exe.with_file_name("eqgame.exe");
    fs::copy(&f.exe, &game)?;
    assert!(validate(&game).is_err());
    assert!(validate(&f.exe.with_extension("cmd")).is_err());
    assert!(validate(Path::new("P99LoginProxy.exe")).is_err());
    fs::write(&f.exe, "wrong format")?;
    assert!(validate(&f.exe).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuse_symlinks_and_non_executable_proxies() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new()?;
    symlink(&f.exe, f.root.path().join("proxyconfig.ini"))?;
    assert!(inspect(&f.exe, &f.target).is_err());
    let alias = f.exe.with_file_name("P99LoginProxy.AppImage");
    symlink(&f.exe, &alias)?;
    assert!(validate(&alias).is_err());
    fs::set_permissions(&f.exe, fs::Permissions::from_mode(0o600))?;
    assert!(validate(&f.exe).is_err());
    Ok(())
}

#[test]
fn route_requires_one_active_login_server_and_never_repairs_it() -> Result<()> {
    let f = Fixture::new()?;
    f.setup("")?;
    let path = f.target.join("eqhost.txt");
    assert!(check_route(&f.exe, &f.target).is_err());
    assert!(!path.exists());
    for text in [
        "",
        "Host=127.0.0.1:6998",
        "[LoginServer]\n# Host=127.0.0.1:6998",
        "[Other]\nHost=127.0.0.1:6998",
        "[LoginServer]\nHost=127.0.0.1:6999",
        "[LoginServer]\nHost=direct.example:5998",
        "[LoginServer]\nHost=127.0.0.1:6998\nHost=127.0.0.1:6998",
        "[LoginServer]\nHost=direct.example:5998\nHost=localhost:6998",
        "[LoginServer]\nHost=localhost:6998\n[LoginServer]\nHost=direct.example:5998",
        "[LoginServer]\n#note\rHost=direct.example:5998\nHost=localhost:6998",
        "[LoginServer]\n#note\0\nHost=localhost:6998",
    ] {
        fs::write(&path, text)?;
        assert!(check_route(&f.exe, &f.target).is_err(), "{text:?}");
        assert_eq!(fs::read_to_string(&path)?, text);
    }
    for text in [
        "[LoginServer]\nHost=127.0.0.1:6998\n",
        "\u{feff}[loginserver]\r\n#Host=direct.example:5998\r\nHOST=LOCALHOST:6998\r\n",
    ] {
        fs::write(&path, text)?;
        check_route(&f.exe, &f.target)?;
        assert_eq!(fs::read_to_string(&path)?, text);
    }
    Ok(())
}

#[test]
fn route_matches_reviewed_endpoint_and_v201_bind_defaults() -> Result<()> {
    let f = Fixture::new()?;
    let path = f.target.join("eqhost.txt");
    fs::write(&path, "[LoginServer]\nHost=127.0.0.1:6998")?;
    let reviewed = f.setup("")?;
    for value in [
        "listen_host=0.0.0.0\nallow_non_loopback=true",
        "listen_host=192.0.2.9",
        "listen_host=localhost",
    ] {
        f.setup(value)?;
        check_route(&f.exe, &f.target)?;
    }
    let changed = f.setup("listen_host=127.0.0.2\nlisten_port=7060")?;
    assert_ne!(reviewed, changed);
    assert!(check_route(&f.exe, &f.target).is_err());
    fs::write(&path, "[LoginServer]\nHost=127.0.0.2:7060")?;
    check_route(&f.exe, &f.target)?;
    fs::write(&path, "[LoginServer]\nHost=192.0.2.9:6998")?;
    f.setup("listen_host=192.0.2.9\nallow_non_loopback=on")?;
    assert!(check_route(&f.exe, &f.target).is_err());
    for options in [
        "listen_port=0",
        "listen_port=65536",
        "listen_port=6998\nlisten_port=6998",
        "listen_host=localhost\nlisten_host=127.0.0.1",
    ] {
        assert!(f.setup(options).is_err());
    }
    Ok(())
}

#[test]
fn game_endpoint_uses_only_an_unambiguous_loopback_eqhost() -> Result<()> {
    let f = Fixture::new()?;
    let path = f.target.join("eqhost.txt");
    assert!(game_endpoint(&f.target).is_err());
    for (host, expected) in [
        ("LOCALHOST:6998", "127.0.0.1:6998"),
        ("127.0.0.2:7060", "127.0.0.2:7060"),
    ] {
        fs::write(&path, format!("[LoginServer]\r\nHost={host}\r\n"))?;
        assert_eq!(game_endpoint(&f.target)?, expected.parse::<SocketAddrV4>()?);
    }
    assert!(!f.exe.with_file_name("proxyconfig.ini").exists());
    for host in [
        "127.0.0.1:0",
        "localhost:65536",
        "localhost:+6998",
        "localhost:06998",
        "0.0.0.0:6998",
        "example.invalid:6998",
        "192.0.2.1:6998",
        "localhost:6998\nHost=localhost:6998",
    ] {
        fs::write(&path, format!("[LoginServer]\nHost={host}"))?;
        assert!(game_endpoint(&f.target).is_err(), "{host}");
    }
    Ok(())
}
