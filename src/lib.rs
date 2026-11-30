use notify_rust::Notification;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;

const NETWORK_ICON: &[&str] = &["folder-remote-symbolic", "folder-symbolic"];

const GVFS_NETWORK_SCHEMES: &[&str] = &["smb-share", "sftp", "ftp", "dav", "davs", "nfs", "afp"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppletMountType {
    USB,
    Network,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppletMount {
    pub mount_type: AppletMountType,
    pub label: String,
    pub path: String,
    pub device: String,
    pub disk: Option<String>,
    pub icon: &'static [&'static str],
}

/// Lists removable and network mounts that should be shown in the applet.
///
/// # Errors
///
/// Returns an error if the mount table cannot be read.
pub fn get_all_devices() -> std::io::Result<Vec<AppletMount>> {
    let mut allmounts = vec![];

    let mounts = procfs::mounts().map_err(|err| std::io::Error::other(err.to_string()))?;
    for mount in mounts {
        let mountpoint = mount.fs_file.replace("\\040", " ");
        if mountpoint.starts_with("/run/host/") {
            continue;
        }

        let Some(disk) = disk_of(&mount.fs_spec) else {
            continue;
        };
        if !mountpoint.starts_with("/run/media/")
            && !mountpoint.starts_with("/media/")
            && !is_removable(&disk)
        {
            continue;
        }

        let label = Path::new(&mountpoint)
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());

        allmounts.push(AppletMount {
            mount_type: AppletMountType::USB,
            label,
            path: mountpoint,
            device: mount.fs_spec,
            disk: Some(format!("/dev/{disk}")),
            icon: drive_icon(&disk),
        });
    }

    allmounts.extend(gvfs_mounts());

    Ok(allmounts)
}

fn gvfs_mounts() -> Vec<AppletMount> {
    let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") else {
        return vec![];
    };
    let Ok(entries) = fs::read_dir(Path::new(&runtime).join("gvfs")) else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let scheme = name.split_once(':')?.0;
            if !GVFS_NETWORK_SCHEMES.contains(&scheme) {
                return None;
            }
            Some(AppletMount {
                mount_type: AppletMountType::Network,
                label: gvfs_label(&name),
                path: entry.path().to_string_lossy().into_owned(),
                device: name,
                disk: None,
                icon: NETWORK_ICON,
            })
        })
        .collect()
}

fn gvfs_label(name: &str) -> String {
    let params: HashMap<&str, &str> = name
        .split_once(':')
        .map_or_else(HashMap::new, |(_, rest)| {
            rest.split(',')
                .filter_map(|kv| kv.split_once('='))
                .collect()
        });
    match (
        params.get("share"),
        params.get("server").or(params.get("host")),
    ) {
        (Some(share), Some(server)) => format!("{share} on {server}"),
        (Some(share), None) => (*share).to_string(),
        _ => name.to_string(),
    }
}

fn disk_of(device: &str) -> Option<String> {
    let name = device.strip_prefix("/dev/")?;
    let sys = fs::canonicalize(Path::new("/sys/class/block").join(name)).ok()?;
    let disk = if sys.join("partition").exists() {
        sys.parent()?.to_path_buf()
    } else {
        sys
    };
    disk.file_name()?.to_str().map(str::to_string)
}

fn is_removable(disk: &str) -> bool {
    let flagged = fs::read_to_string(Path::new("/sys/block").join(disk).join("removable"))
        .is_ok_and(|t| t.trim() == "1");
    flagged || is_usb(disk)
}

fn is_usb(disk: &str) -> bool {
    fs::canonicalize(Path::new("/sys/block").join(disk)).is_ok_and(|path| {
        path.components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with("usb"))
    })
}

fn drive_icon(disk: &str) -> &'static [&'static str] {
    let solid_state =
        fs::read_to_string(Path::new("/sys/block").join(disk).join("queue/rotational"))
            .is_ok_and(|t| t.trim() == "0");
    match (solid_state, is_usb(disk)) {
        (true, true) => &[
            "drive-harddisk-solidstate-usb",
            "drive-harddisk-solidstate",
            "drive-harddisk",
            "drive",
        ],
        (false, true) => &[
            "drive-harddisk-usb-symbolic",
            "drive-harddisk-symbolic",
            "drive-symbolic",
        ],
        (true, false) => &["drive-harddisk-solidstate", "drive-harddisk", "drive"],
        (false, false) => &["drive-harddisk-symbolic", "drive-symbolic"],
    }
}

/// Unmounts the given mount point and powers off its disk when applicable.
///
/// # Errors
///
/// Returns an error if the mount is gone, or if unmounting or powering off fails.
pub fn unmount(mountpoint: &str) -> Result<(), String> {
    let mount = get_all_devices()
        .map_err(|err| err.to_string())?
        .into_iter()
        .find(|m| m.path == mountpoint)
        .ok_or_else(|| format!("{mountpoint} is no longer mounted"))?;

    match &mount.mount_type {
        AppletMountType::USB => {
            run_host("udisksctl", &["unmount", "-b", &mount.device])?;
            if let Some(disk) = &mount.disk {
                run_host("udisksctl", &["power-off", "-b", disk])
                    .map_err(|err| format!("Unmounted, but could not power off: {err}"))?;
            }
            Ok(())
        }
        AppletMountType::Network => run_host("gio", &["mount", "-u", mountpoint]),
    }
}

fn run_host(program: &str, args: &[&str]) -> Result<(), String> {
    let output = host_command(program)
        .args(args)
        .output()
        .map_err(|err| format!("{program}: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.trim();
        if message.is_empty() {
            Err(format!("{program} exited with {}", output.status))
        } else {
            Err(message.to_string())
        }
    }
}

fn host_command(program: &str) -> Command {
    if is_flatpak() {
        let mut command = Command::new("flatpak-spawn");
        command.arg("--host").arg(program);
        command
    } else {
        Command::new(program)
    }
}

pub fn open_path(path: Option<&str>) {
    let target = match path {
        Some(path) => path.to_string(),
        None => std::env::var("HOME").unwrap_or_default(),
    };
    let mut command = host_command("xdg-open");
    command.arg(target);
    std::thread::spawn(move || {
        if let Err(err) = command.status() {
            eprintln!("Error: {err}");
        }
    });
}

pub fn send_notification(title: &str, desc: &str) {
    let result = Notification::new()
        .summary(title)
        .body(desc)
        .icon("media-eject-symbolic")
        .show();
    if let Err(err) = result {
        eprintln!("Error: {err}");
    }
}

#[cfg(feature = "flatpak")]
fn is_flatpak() -> bool {
    true
}

#[cfg(not(feature = "flatpak"))]
fn is_flatpak() -> bool {
    false
}
