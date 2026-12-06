//! # dc-setup
//!
//! One-time host preparation so the app can talk to phones, asking the user
//! for permission with the platform's own dialog:
//!
//! | OS      | what is needed                         | how permission is asked              |
//! |---------|----------------------------------------|--------------------------------------|
//! | Linux   | udev rule giving the seat user access  | `pkexec` → polkit password dialog    |
//! | Windows | nothing if Samsung's driver is present  | `run_elevated` → UAC prompt (drivers)|
//! |         | (Download mode is opened as a COM port)|                                      |
//! | macOS   | nothing (CDC port `/dev/cu.usbmodem*`) | `run_elevated` → admin password      |


use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("the user cancelled the permission prompt")]
    Cancelled,
    #[error("no way to ask for administrator rights ({0})")]
    NoElevation(String),
    #[error("setup command failed: {0}")]
    Failed(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Result of a permission check for one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Granted,
    /// Device node exists but we may not open it → [`install_usb_access`] fixes it.
    Denied,
    /// Not applicable / cannot tell on this platform.
    Unknown,
}

pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/51-droidconfigurator.rules";
pub const UDEV_RULES: &str = include_str!("../../../packaging/linux/51-droidconfigurator.rules");

/// Can the current user open the USB device whose sysfs path is `sysfs`
/// (the device key produced by `dc-usb` on Linux)?
pub fn check_access(device_key: &str) -> Access {
    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        let read = |f: &str| std::fs::read_to_string(Path::new(device_key).join(f)).ok()?.trim().parse::<u32>().ok();
        let (Some(bus), Some(dev)) = (read("busnum"), read("devnum")) else {
            return Access::Unknown;
        };
        let node = format!("/dev/bus/usb/{bus:03}/{dev:03}");
        match std::fs::OpenOptions::new().read(true).write(true).open(&node) {
            Ok(_) => Access::Granted,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Access::Denied,
            Err(_) => Access::Unknown,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device_key;
        Access::Unknown
    }
}

/// Is our udev rule installed with the current content?
pub fn udev_rule_installed() -> bool {
    std::fs::read_to_string(UDEV_RULE_PATH).is_ok_and(|s| s == UDEV_RULES)
}

/// Make phones accessible to the logged-in user. Shows the OS password /
/// consent dialog. A no-op where nothing is required.
pub fn install_usb_access() -> Result<(), SetupError> {
    #[cfg(target_os = "linux")]
    {
        let tmp = std::env::temp_dir().join(format!("droidconfigurator-{}.rules", std::process::id()));
        std::fs::write(&tmp, UDEV_RULES)?;
        let script = format!(
            "install -m 0644 '{src}' '{dst}' && udevadm control --reload-rules && \
             udevadm trigger --subsystem-match=usb --action=change && udevadm settle --timeout=5",
            src = tmp.display(),
            dst = UDEV_RULE_PATH
        );
        let r = run_elevated("/bin/sh", &["-c", &script]);
        let _ = std::fs::remove_file(&tmp);
        r
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

/// Run `program args…` with administrator rights, asking the user with the
/// native dialog. Blocks until it finishes.
pub fn run_elevated(program: &str, args: &[&str]) -> Result<(), SetupError> {
    #[cfg(target_os = "linux")]
    {
        // pkexec: graphical polkit agent in a desktop session, text agent on a TTY.
        if which("pkexec") {
            let st = Command::new("pkexec").arg(program).args(args).status()?;
            return match st.code() {
                Some(0) => Ok(()),
                // 126: dialog dismissed / not authorized, 127: no agent / auth failed
                Some(126) | Some(127) => Err(SetupError::Cancelled),
                c => Err(SetupError::Failed(format!("pkexec exit {c:?}"))),
            };
        }
        if which("sudo") && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            let st = Command::new("sudo").arg(program).args(args).status()?;
            return if st.success() { Ok(()) } else { Err(SetupError::Failed(format!("sudo {st}"))) };
        }
        Err(SetupError::NoElevation("neither pkexec nor an interactive sudo is available".into()))
    }
    #[cfg(target_os = "macos")]
    {
        // Native "… wants to make changes. Enter your password" dialog.
        let cmd = std::iter::once(program).chain(args.iter().copied()).map(sh_quote).collect::<Vec<_>>().join(" ");
        let script = format!("do shell script \"{}\" with administrator privileges", cmd.replace('\\', "\\\\").replace('"', "\\\""));
        let out = Command::new("osascript").arg("-e").arg(script).output()?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("-128") {
            return Err(SetupError::Cancelled);
        }
        Err(SetupError::Failed(err.into_owned()))
    }
    #[cfg(target_os = "windows")]
    {
        // UAC consent dialog via ShellExecute "runas"; wait for completion.
        let ps_args = args.iter().map(|a| format!("'{}'", a.replace('\'', "''"))).collect::<Vec<_>>().join(",");
        let arglist = if args.is_empty() { String::new() } else { format!(" -ArgumentList {ps_args}") };
        let script = format!(
            "try {{ $p = Start-Process -FilePath '{}'{arglist} -Verb RunAs -Wait -PassThru; exit $p.ExitCode }} catch {{ exit 1223 }}",
            program.replace('\'', "''")
        );
        let st = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).status()?;
        match st.code() {
            Some(0) => Ok(()),
            Some(1223) => Err(SetupError::Cancelled), // ERROR_CANCELLED
            c => Err(SetupError::Failed(format!("exit {c:?}"))),
        }
    }
}

#[cfg(target_os = "linux")]
fn which(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

#[cfg(target_os = "macos")]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rules_cover_all_vendors() {
        for vid in ["04e8", "18d1", "2717", "05c6"] {
            assert!(super::UDEV_RULES.contains(vid), "{vid}");
        }
    }
}
