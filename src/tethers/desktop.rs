//! Commands from desktop entries, for windows whose process says nothing useful.
//!
//! An X11 window comes from xwayland-satellite, and a sandboxed or single-instance app's window
//! from some process other than the one that was launched: the desktop entry with the window's
//! app id knows how to start the app.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Folders holding desktop entries, most important first.
fn application_dirs() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".local/share")));
    let data_dirs = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| String::from("/usr/local/share:/usr/share"));

    data_home
        .into_iter()
        .chain(data_dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from))
        .map(|dir| dir.join("applications"))
        .collect()
}

/// The command of the desktop entry for an app id: the one named after it, else one whose
/// `StartupWMClass` is the app id.
pub fn command_for_app_id(app_id: &str) -> Option<Vec<String>> {
    let dirs = application_dirs();
    let file_name = format!("{app_id}.desktop");

    for dir in &dirs {
        for name in [file_name.clone(), file_name.to_lowercase()] {
            if let Some(command) = read_exec(&dir.join(&name), None) {
                return Some(command);
            }
        }
    }

    for dir in &dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "desktop") {
                if let Some(command) = read_exec(&path, Some(app_id)) {
                    return Some(command);
                }
            }
        }
    }
    None
}

/// The `Exec` of a desktop entry, as arguments. With `wm_class`, only if the entry's
/// `StartupWMClass` is that (ignoring case).
fn read_exec(path: &Path, wm_class: Option<&str>) -> Option<Vec<String>> {
    let text = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut exec = None;
    let mut class = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(value) = line.strip_prefix("Exec=") {
            exec = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("StartupWMClass=") {
            class = Some(value.to_owned());
        }
    }

    if let Some(wm_class) = wm_class {
        if !class.is_some_and(|c| c.eq_ignore_ascii_case(wm_class)) {
            return None;
        }
    }
    parse_exec(&exec?)
}

/// Splits an `Exec` value into arguments: double quotes group, backslash escapes inside them,
/// and the field codes (`%f`, `%U`, …) are dropped since no files are being opened.
pub fn parse_exec(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_arg = false;
    let mut chars = exec.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '"' => {
                has_arg = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => current.extend(chars.next()),
                        c => current.push(c),
                    }
                }
            }
            ' ' | '\t' => {
                if has_arg {
                    args.push(std::mem::take(&mut current));
                    has_arg = false;
                }
            }
            '%' => match chars.next() {
                Some('%') => {
                    current.push('%');
                    has_arg = true;
                }
                // A field code: nothing to put there.
                Some(_) | None => {}
            },
            c => {
                current.push(c);
                has_arg = true;
            }
        }
    }
    if has_arg {
        args.push(current);
    }

    (!args.is_empty()).then_some(args)
}

/// Whether a program can be run: a path to an executable file, or a name found in `$PATH`.
pub fn is_runnable(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    let executable = |path: &Path| {
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        // `~` is expanded when spawning.
        return program.starts_with('~') || executable(Path::new(program));
    }
    env::var_os("PATH").is_some_and(|paths| {
        env::split_paths(&paths).any(|dir| executable(&dir.join(program)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_lines_become_arguments() {
        assert_eq!(parse_exec("filmcraft %F"), Some(vec!["filmcraft".into()]));
        assert_eq!(
            parse_exec(r#"env FOO=1 "my app" --name "a \"b\"" %u"#),
            Some(vec![
                "env".into(),
                "FOO=1".into(),
                "my app".into(),
                "--name".into(),
                r#"a "b""#.into(),
            ])
        );
        assert_eq!(parse_exec("app --pct=50%%"), Some(vec!["app".into(), "--pct=50%".into()]));
        assert_eq!(parse_exec("  %U "), None);
    }
}
