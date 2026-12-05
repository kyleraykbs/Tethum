//! Killing a window's app with SIGKILL, for when closing it nicely does not work.
//!
//! A Wayland window's client process is the app. An X11 window's client is xwayland-satellite,
//! which carries every X11 window: killing it would take all of them down. For those, the app is
//! found among the processes on the same X display, by the program its desktop entry runs; when
//! that does not single out one app, nothing is killed.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::tethers::desktop;

/// SIGKILLs the app behind a window whose client process is `pid`, with `app_id`. Returns the
/// processes killed.
pub fn kill_window_process(pid: i32, app_id: Option<&str>) -> Result<Vec<i32>, String> {
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err(format!("refusing to kill pid {pid}"));
    }

    let pids = if is_xwayland_satellite(pid) {
        x11_app_pids(pid, app_id)?
    } else {
        vec![pid]
    };

    for &pid in &pids {
        // SAFETY: plain syscall.
        if unsafe { libc::kill(pid, libc::SIGKILL) } != 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("killing pid {pid}: {err}"));
        }
    }
    Ok(pids)
}

/// Name of a process's program: its executable's file name, with a Nix wrapper's
/// `.name-wrapped` back to `name`.
fn program_name(pid: i32) -> Option<String> {
    let exe = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = exe.file_name()?.to_string_lossy().into_owned();
    Some(unwrap_nix_name(&name))
}

fn unwrap_nix_name(name: &str) -> String {
    name.strip_prefix('.')
        .and_then(|n| n.strip_suffix("-wrapped"))
        .unwrap_or(name)
        .to_owned()
}

fn is_xwayland_satellite(pid: i32) -> bool {
    program_name(pid).is_some_and(|name| name == "xwayland-satellite")
}

/// The display xwayland-satellite serves: its first argument starting with `:`.
fn satellite_display(pid: i32) -> Option<String> {
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    cmdline
        .split(|&b| b == 0)
        .filter_map(|arg| std::str::from_utf8(arg).ok())
        .find(|arg| arg.starts_with(':'))
        .map(str::to_owned)
}

fn env_var(pid: i32, name: &str) -> Option<String> {
    let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
    environ.split(|&b| b == 0).find_map(|var| {
        let var = std::str::from_utf8(var).ok()?;
        let (key, value) = var.split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

fn parent_pid(pid: i32) -> Option<i32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid ...`; comm can hold spaces and parentheses.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The processes of the X11 app with `app_id`, on the display of the xwayland-satellite
/// `satellite`: those running the program of its desktop entry, as one process tree.
fn x11_app_pids(satellite: i32, app_id: Option<&str>) -> Result<Vec<i32>, String> {
    let app_id = app_id.ok_or("the X11 window has no app id to find its app by")?;
    let display =
        satellite_display(satellite).ok_or("cannot tell which X display xwayland-satellite serves")?;

    // What the app runs as: its desktop entry's program, and the app id itself (some apps are
    // their own app id).
    let mut names = HashSet::new();
    if let Some(command) = desktop::command_for_app_id(app_id) {
        for arg in command.iter().filter(|a| !a.contains('=')).take(1) {
            let base = Path::new(arg)
                .file_name()
                .map_or_else(|| arg.clone(), |n| n.to_string_lossy().into_owned());
            names.insert(unwrap_nix_name(&base));
        }
    }
    names.insert(app_id.to_owned());
    names.insert(app_id.rsplit('.').next().unwrap_or(app_id).to_lowercase());

    let candidates: Vec<i32> = fs::read_dir("/proc")
        .map_err(|e| format!("reading /proc: {e}"))?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter(|&pid| pid != satellite)
        .filter(|&pid| program_name(pid).is_some_and(|n| names.contains(&n)))
        .filter(|&pid| env_var(pid, "DISPLAY").as_deref() == Some(display.as_str()))
        .collect();

    // One app is one tree: its root, and processes of the same program under it.
    let roots: Vec<i32> = candidates
        .iter()
        .copied()
        .filter(|&pid| parent_pid(pid).is_none_or(|parent| !candidates.contains(&parent)))
        .collect();
    match roots.len() {
        0 => Err(format!(
            "no process of {app_id} found on X display {display} (looked for {names:?})"
        )),
        1 => Ok(candidates),
        n => Err(format!(
            "{n} instances of {app_id} are running on X display {display}; not guessing which one"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nix_wrappers_unwrap() {
        assert_eq!(unwrap_nix_name(".filmcraft-wrapped"), "filmcraft");
        assert_eq!(unwrap_nix_name("filmcraft"), "filmcraft");
    }

    #[test]
    fn refuses_itself_and_init() {
        assert!(kill_window_process(1, None).is_err());
        assert!(kill_window_process(std::process::id() as i32, None).is_err());
    }

    #[test]
    fn parent_of_this_process() {
        assert_eq!(
            parent_pid(std::process::id() as i32),
            Some(std::os::unix::process::parent_id() as i32)
        );
    }
}
