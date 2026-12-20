//! Local evidence only. Never request command lines, process environments,
//! accounts or network traffic. A bound endpoint still needs player confirmation.
use super::*;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    path: PathBuf,
    pid: u32,
    started: u64,
}

impl Instance {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn candidate(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    name.strip_prefix("p99loginproxy")
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(['.', '-', '_']))
}

fn process_list() -> Result<System> {
    let mut system = System::new().context("Cannot inspect running applications.")?;
    let basic = ProcessRefreshKind::nothing().without_tasks();
    ensure!(
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, basic) > 0,
        "Cannot check running applications. Use the proxy directly."
    );
    Ok(system)
}

fn proxy_process(p: &sysinfo::Process) -> bool {
    candidate(p.name()) && p.status() != sysinfo::ProcessStatus::Zombie
}

/// A duplicate-start hint only. Never trust a process name to attest a
/// binary, identify the active installation or infer login readiness. A
/// Linux AppImage can present both a runtime and an inner process.
pub fn detected() -> Result<bool> {
    Ok(process_list()?.processes().values().any(proxy_process))
}

/// Only a hint until the user recognizes the program and confirms readiness.
/// An inaccessible process, multiple candidates or an AppImage's detached
/// inner binary need a manual handoff. Never guess which one owns the tray.
pub fn running() -> Result<Option<Instance>> {
    let mut system = process_list()?;
    let mut matches = system.processes().values().filter(|p| proxy_process(p));
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    let pid = first.pid();
    ensure!(
        matches.next().is_none(),
        "Multiple proxy processes detected. Use the proxy directly."
    );
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_exe(UpdateKind::Always),
    );
    let process = system
        .process(pid)
        .context("The proxy exited. Check the tray again.")?;
    let path = process
        .exe()
        .context("Cannot verify the running proxy. Use its tray menu.")?;
    ensure!(
        process.start_time() > 0
            && candidate(process.name())
            && local_path(path)
            && path.file_name().is_some_and(candidate),
        "Cannot identify the running proxy. Use its tray menu."
    );
    Ok(Some(Instance {
        path: path.to_owned(),
        pid: pid.as_u32(),
        started: process.start_time(),
    }))
}

impl Settings {
    /// Check before review and again immediately before background startup.
    /// Briefly bind without sending anything. The proxy performs its own
    /// exclusive bind and single-instance arbitration after we release it.
    pub fn check_stopped(&self) -> Result<()> {
        ensure!(
            running()?.is_none(),
            "A proxy is already running. Check its tray window and confirm readiness instead."
        );
        std::net::UdpSocket::bind(self.local_endpoint()?)
            .context("Proxy login port unavailable. Check the proxy window before continuing.")?;
        Ok(())
    }

    pub fn instance(&self) -> Result<Instance> {
        let endpoint = self.local_endpoint()?;
        let instance =
            running()?.context("Start the selected proxy and confirm readiness in its window.")?;
        ensure!(
            instance.path.canonicalize()? == self.exe.path().canonicalize()?,
            "A different proxy is running. Select that installation or use its tray menu."
        );
        ensure!(
            owns(&instance, endpoint)?,
            "The selected proxy is not listening on its configured login port. Check its window and try again."
        );
        Ok(instance)
    }
}

#[cfg(any(windows, test))]
fn owner(line: &str, address: SocketAddrV4) -> Option<u32> {
    let mut parts = line.split_ascii_whitespace();
    if parts.next()? != "UDP" {
        return None;
    }
    let local = parts.next()?.parse::<SocketAddrV4>().ok()?;
    if local != address && !(local.ip().is_unspecified() && local.port() == address.port()) {
        return None;
    }
    parts.last()?.parse().ok()
}

#[cfg(windows)]
fn owns(instance: &Instance, address: SocketAddrV4) -> Result<bool> {
    use std::{os::windows::process::CommandExt, process::Stdio};
    // Numeric UDP table only. Walk one line at a time and retain only the
    // matching PID. No name resolution, shell, command-line secrets or logs.
    let root = PathBuf::from(std::env::var_os("SystemRoot").context("Missing Windows directory")?);
    ensure!(local_path(&root), "Expected a local Windows directory");
    let mut child = Command::new(root.join("System32/netstat.exe"))
        .args(["-ano", "-p", "udp"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot check the proxy listener. Use the proxy directly.")?;
    let mut found = None;
    let mut conflict = false;
    let stream = child.stdout.take().context("Missing UDP status")?;
    for line in BufReader::new(stream).split(b'\n') {
        let Ok(line) = line else {
            conflict = true;
            break;
        };
        if let Some(pid) = owner(&String::from_utf8_lossy(&line), address) {
            conflict |= found.replace(pid).is_some();
        }
    }
    Ok(child.wait()?.success() && !conflict && found == Some(instance.pid))
}

#[cfg(any(target_os = "linux", test))]
fn socket_inode(line: &str, address: SocketAddrV4) -> Option<&str> {
    let mut fields = line.split_ascii_whitespace();
    let (ip, port) = fields.nth(1)?.split_once(':')?;
    let ip = Ipv4Addr::from(u32::from_str_radix(ip, 16).ok()?.to_ne_bytes());
    if u16::from_str_radix(port, 16).ok()? != address.port()
        || (!ip.is_unspecified() && &ip != address.ip())
    {
        return None;
    }
    fields.nth(7)
}

#[cfg(target_os = "linux")]
fn owns(instance: &Instance, address: SocketAddrV4) -> Result<bool> {
    let mut inode = None;
    for line in BufReader::new(File::open("/proc/net/udp")?).lines() {
        if let Some(id) = socket_inode(&line?, address)
            && inode.replace(format!("socket:[{id}]")).is_some()
        {
            return Ok(false);
        }
    }
    let Some(inode) = inode else { return Ok(false) };
    for entry in fs::read_dir(format!("/proc/{}/fd", instance.pid))? {
        if fs::read_link(entry?.path()).is_ok_and(|link| link == Path::new(&inode)) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn owns(_: &Instance, _: SocketAddrV4) -> Result<bool> {
    anyhow::bail!("Use the proxy directly on this platform.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_portable_proxy_processes_including_short_linux_names() {
        for name in [
            "P99LoginProxy",
            "P99LoginProxy.exe",
            "p99loginproxy-2.0.1.exe",
            "P99LoginProxy.A",
        ] {
            assert!(candidate(name.as_ref()));
        }
        for name in [
            "eqgame.exe",
            "P99LoginProxyHelper",
            "other-P99LoginProxy.exe",
        ] {
            assert!(!candidate(name.as_ref()));
        }
    }

    #[test]
    fn only_the_selected_udp_endpoint_is_relevant() {
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 6998);
        assert_eq!(owner(" UDP 127.0.0.1:6998 *:* 321", addr), Some(321));
        assert_eq!(owner(" UDP 0.0.0.0:6998 *:* 456", addr), Some(456));
        for line in [
            "TCP 127.0.0.1:6998 *:* 321",
            "UDP 127.0.0.1:6999 *:* 321",
            "UDP 127.0.0.2:6998 *:* 321",
        ] {
            assert!(owner(line, addr).is_none());
        }
        assert_eq!(
            socket_inode(
                "42: 0100007F:1B56 00000000:0000 07 0:0 00:0 0 1000 0 5003 2",
                addr
            ),
            Some("5003")
        );
        assert!(
            socket_inode(
                "42: 0100007F:1B57 00000000:0000 07 0:0 00:0 0 1000 0 5003 2",
                addr
            )
            .is_none()
        );
    }
}
