//! Tether templates: apps spawned together whose windows are tied as they open.
//!
//! A template ([`TetherTemplate`]) is a JSON file under `$XDG_CONFIG_HOME/tethum/tethers`, in any
//! folder structure; its name is its path in there without `.json` (`work/dev`). Loading one
//! spawns every app and remembers a slot for each; a window that opens claims its slot, is
//! placed where the template puts it around the active camera, and is tied to the windows of
//! the slots the template ties its slot to. Saving a tether writes the windows tied to one
//! window, with their commands, app ids, sizes and offsets, back out as a template.
//!
//! A window is recognized by the environment of the process that opened it, which carries
//! [`ENV_VAR`] from the spawn. An app that opens its windows from another process (one
//! instance serving every launch, or an X11 app through xwayland-satellite) is recognized by its
//! app id instead, for as long as its slot waits ([`CLAIM_TIMEOUT`]).

use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use directories::ProjectDirs;
use smithay::desktop::Window;
use smithay::utils::{Logical, Point, Rectangle, Size};
use tethum_ipc::{TetherTemplate, TetherTemplateInfo, TetherWindow};

use crate::tethum::Tethum;

pub mod desktop;
use crate::utils::spawning::spawn_with_env;
use crate::utils::with_toplevel_role;

/// Environment variable naming the load and slot a spawned app belongs to: `<load>:<slot>`.
pub const ENV_VAR: &str = "TETHUM_TETHER";

/// How long a slot waits for its window. Past that, a window with the same app id is just a
/// window.
const CLAIM_TIMEOUT: Duration = Duration::from_secs(60);

/// Folder holding the templates.
pub fn directory() -> Result<PathBuf, String> {
    let dirs = ProjectDirs::from("", "", "tethum")
        .ok_or_else(|| String::from("no home directory to find the config folder in"))?;
    Ok(dirs.config_dir().join("tethers"))
}

/// Path of the template file a name means: under [`directory`] with `.json` added, or the
/// name itself if it is an absolute path.
pub fn resolve(name: &str) -> Result<PathBuf, String> {
    let path = Path::new(name);
    if path.is_absolute() {
        return Ok(path.to_owned());
    }

    if name.is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!(
            "invalid tether name {name:?}: use a path like work/dev, without . or .."
        ));
    }

    let mut path = directory()?.join(path).into_os_string();
    if !name.ends_with(".json") {
        path.push(".json");
    }
    Ok(PathBuf::from(path))
}

/// Reads and checks a template.
pub fn read(path: &Path) -> Result<TetherTemplate, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("error reading {path:?}: {err}"))?;
    let template: TetherTemplate =
        serde_json::from_str(&text).map_err(|err| format!("error parsing {path:?}: {err}"))?;
    validate(&template).map_err(|err| format!("{path:?}: {err}"))?;
    Ok(template)
}

fn validate(template: &TetherTemplate) -> Result<(), String> {
    if template.windows.is_empty() {
        return Err(String::from("the template has no windows"));
    }
    for (idx, window) in template.windows.iter().enumerate() {
        if window.command.is_empty() {
            return Err(format!("window {idx} has an empty command"));
        }
    }
    let count = template.windows.len();
    for &[a, b] in &template.ties {
        if a >= count || b >= count || a == b {
            return Err(format!(
                "tie [{a}, {b}] does not join two of the {count} windows"
            ));
        }
    }
    Ok(())
}

/// Writes a template, creating its folders. Refuses to replace an existing one unless
/// `overwrite`.
pub fn write(path: &Path, template: &TetherTemplate, overwrite: bool) -> Result<(), String> {
    if !overwrite && path.exists() {
        return Err(format!(
            "{path:?} already exists: overwrite it, or pick another name"
        ));
    }

    let dir = path
        .parent()
        .ok_or_else(|| format!("{path:?} has no folder"))?;
    fs::create_dir_all(dir).map_err(|err| format!("error creating {dir:?}: {err}"))?;

    let mut text = serde_json::to_string_pretty(template).map_err(|err| err.to_string())?;
    text.push('\n');

    // Write next to it and rename over it, so a crash never leaves half a template.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let res = fs::File::create(&tmp)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&tmp, path));
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("error writing {path:?}: {err}"));
    }
    Ok(())
}

/// Every template under [`directory`], sorted by name.
pub fn list() -> Result<Vec<TetherTemplateInfo>, String> {
    let root = directory()?;
    let mut found = Vec::new();
    collect(&root, &root, &mut found);
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

fn collect(root: &Path, dir: &Path, found: &mut Vec<TetherTemplateInfo>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // Follows symlinks: Home Manager links declared templates in.
        if path.is_dir() {
            collect(root, &path, found);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Ok(relative) = path.with_extension("").strip_prefix(root).map(Path::to_owned) else {
            continue;
        };
        found.push(TetherTemplateInfo {
            name: relative.to_string_lossy().into_owned(),
            path: path.to_string_lossy().into_owned(),
            template: read(&path),
        });
    }
}

/// Template loads whose windows are still opening.
#[derive(Debug, Default)]
pub struct Loads {
    next_id: u64,
    loads: Vec<Load>,
}

#[derive(Debug)]
struct Load {
    id: u64,
    started: Instant,
    /// Ocean point the template's offsets are relative to: the center of the active camera's
    /// view when the template was loaded, or when its first window opened if there was no
    /// camera then (loading at startup, before the outputs).
    anchor: Option<Point<f64, Logical>>,
    slots: Vec<Slot>,
    ties: Vec<[usize; 2]>,
}

#[derive(Debug)]
struct Slot {
    window: TetherWindow,
    claimed: Option<Window>,
}

impl Load {
    fn is_done(&self) -> bool {
        self.slots.iter().all(|slot| slot.claimed.is_some())
            || self.started.elapsed() > CLAIM_TIMEOUT
    }
}

impl Tethum {
    /// Loads a template: spawns its apps, whose windows are tied as they open. Returns the
    /// template's path and how many apps were spawned.
    pub fn load_tether(&mut self, name: &str) -> Result<(PathBuf, usize), String> {
        let path = resolve(name)?;
        let template = read(&path)?;

        let loads = &mut self.tether_loads;
        loads.loads.retain(|load| !load.is_done());
        loads.next_id += 1;
        let id = loads.next_id;

        for (idx, window) in template.windows.iter().enumerate() {
            let (token, _) = self.activation_state.create_external_token(None);
            let env = vec![(String::from(ENV_VAR), format!("{id}:{idx}"))];
            spawn_with_env(runnable_command(window), Some(token.clone()), env);
        }

        let spawned = template.windows.len();
        self.tether_loads.loads.push(Load {
            id,
            started: Instant::now(),
            anchor: self.layout.active_view_center(),
            slots: template
                .windows
                .into_iter()
                .map(|window| Slot {
                    window,
                    claimed: None,
                })
                .collect(),
            ties: template.ties,
        });

        Ok((path, spawned))
    }

    /// A window just opened: if a loading template waits for it, places it and ties it.
    pub fn claim_tether_window(&mut self, window: &Window) {
        let loads = &mut self.tether_loads;
        loads.loads.retain(|load| !load.is_done());
        if loads.loads.is_empty() {
            return;
        }

        let Some(mapped) = self.layout.windows().map(|(_, m)| m).find(|m| m.window == *window)
        else {
            return;
        };
        let toplevel = mapped.toplevel();
        // Dialogs belong to their parent, not to a slot of their own.
        if toplevel.parent().is_some() {
            return;
        }
        let app_id = with_toplevel_role(toplevel, |role| role.app_id.clone());
        let tag = mapped
            .credentials()
            .and_then(|creds| process_env(creds.pid, ENV_VAR));

        let Some((load_idx, slot_idx)) = find_slot(&loads.loads, tag.as_deref(), app_id.as_deref())
        else {
            return;
        };

        let anchor = self.layout.active_view_center();
        let load = &mut self.tether_loads.loads[load_idx];
        let anchor = *load.anchor.get_or_insert(anchor.unwrap_or_default());
        let slot = &mut load.slots[slot_idx];
        slot.claimed = Some(window.clone());

        let offset = slot.window.offset.map_or(Point::default(), |[x, y]| Point::from((x, y)));
        let size = slot
            .window
            .size
            .map(|[w, h]| Size::from((f64::from(w), f64::from(h))));
        let command = slot.window.command.clone();

        // Tie it to the windows already there that the template ties its slot to.
        let partners: Vec<Window> = load
            .ties
            .iter()
            .filter_map(|&[a, b]| match (a == slot_idx, b == slot_idx) {
                (true, _) => Some(b),
                (_, true) => Some(a),
                _ => None,
            })
            .filter_map(|other| load.slots[other].claimed.clone())
            .collect();

        self.layout.with_windows_mut(|mapped, _| {
            if mapped.window == *window {
                mapped.set_tether_command(Some(command.clone()));
            }
        });
        self.layout.place_free_window(window, anchor + offset, size);
        for partner in partners {
            if !self.layout.are_tied(window, &partner) {
                self.layout.toggle_tie(window, &partner);
            }
        }
        self.queue_redraw_all();
    }

    /// The template for the tether of a window (the focused one if `None`): every window tied to
    /// it, directly or through others.
    pub fn export_tether(&self, window: Option<u64>) -> Result<TetherTemplate, String> {
        let start = match window {
            Some(id) => self
                .layout
                .windows()
                .map(|(_, m)| m)
                .find(|m| m.id().get() == id)
                .ok_or_else(|| format!("no window with id {id}"))?,
            None => self
                .layout
                .focus()
                .ok_or_else(|| String::from("no window is focused"))?,
        };

        let group = self.layout.tie_group(&start.window);
        let mut windows = Vec::new();
        let mut rects = Vec::new();
        for id in &group {
            let Some(mapped) = self.layout.windows().map(|(_, m)| m).find(|m| m.window == *id) else {
                continue;
            };
            let Some(rect) = self.layout.free_window_rect(id) else {
                continue;
            };
            let (app_id, title) =
                with_toplevel_role(mapped.toplevel(), |role| (role.app_id.clone(), role.title.clone()));
            let command = mapped
                .tether_command()
                .map(<[String]>::to_vec)
                .or_else(|| mapped.credentials().and_then(|c| process_command(c.pid)))
                .or_else(|| app_id.as_deref().and_then(desktop::command_for_app_id))
                .or_else(|| app_id.clone().map(|app_id| vec![app_id]))
                .ok_or_else(|| {
                    format!(
                        "no command found for window {}",
                        title.as_deref().unwrap_or("(untitled)")
                    )
                })?;

            windows.push(TetherWindow {
                command,
                app_id,
                title,
                offset: None,
                size: Some([rect.size.w.round() as i32, rect.size.h.round() as i32]),
            });
            rects.push((id.clone(), rect));
        }

        // Offsets from the center of everything, so loading centers the tether on the camera.
        let bounds = rects
            .iter()
            .map(|(_, rect)| *rect)
            .reduce(|a, b| a.merge(b))
            .unwrap_or_else(|| Rectangle::new(Point::default(), Size::default()));
        let center = bounds.loc + bounds.size.to_point().downscale(2.);
        for (window, (_, rect)) in windows.iter_mut().zip(&rects) {
            let offset = rect.loc + rect.size.to_point().downscale(2.) - center;
            window.offset = Some([offset.x.round(), offset.y.round()]);
        }

        let index = |id: &Window| rects.iter().position(|(other, _)| other == id);
        let ties = self
            .layout
            .tie_segments()
            .filter_map(|(a, b, _, _)| Some([index(&a.window)?, index(&b.window)?]))
            .collect();

        Ok(TetherTemplate { windows, ties })
    }
}

/// The slot a new window claims: the one named by the tag of its process, else the oldest
/// waiting slot with its app id.
fn find_slot(loads: &[Load], tag: Option<&str>, app_id: Option<&str>) -> Option<(usize, usize)> {
    let waiting = |load: &Load, idx: usize| load.slots.get(idx).is_some_and(|s| s.claimed.is_none());

    if let Some((load_id, slot)) = tag
        .and_then(|tag| tag.split_once(':'))
        .and_then(|(load, slot)| Some((load.parse::<u64>().ok()?, slot.parse::<usize>().ok()?)))
    {
        if let Some(load_idx) = loads.iter().position(|load| load.id == load_id) {
            if waiting(&loads[load_idx], slot) {
                return Some((load_idx, slot));
            }
            // Its slot is taken: a second window of the same app. Not part of the tether.
            return None;
        }
    }

    let app_id = app_id?;
    loads.iter().enumerate().find_map(|(load_idx, load)| {
        load.slots
            .iter()
            .position(|slot| {
                slot.claimed.is_none() && slot.window.app_id.as_deref() == Some(app_id)
            })
            .map(|slot| (load_idx, slot))
    })
}

/// The command to spawn for a template window. A program that cannot be found is looked up as
/// an app id among the desktop entries (the program itself, then the window's app id): older
/// templates saved an X11 app's app id where its command belonged.
fn runnable_command(window: &TetherWindow) -> Vec<String> {
    let program = &window.command[0];
    if desktop::is_runnable(program) {
        return window.command.clone();
    }
    let from_entry = desktop::command_for_app_id(program).or_else(|| {
        window
            .app_id
            .as_deref()
            .and_then(desktop::command_for_app_id)
    });
    match from_entry {
        Some(command) => {
            debug!("tether: {program:?} is not a program; using its desktop entry: {command:?}");
            command
        }
        None => {
            warn!("tether: {program:?} is not a program, and no desktop entry names it");
            window.command.clone()
        }
    }
}

/// Value of an environment variable of a process, if it can be read.
fn process_env(pid: i32, name: &str) -> Option<String> {
    let environ = fs::read(format!("/proc/{pid}/environ")).ok()?;
    environ.split(|&b| b == 0).find_map(|var| {
        let var = std::str::from_utf8(var).ok()?;
        let (key, value) = var.split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

/// The command line of a process, made reusable: a program in the Nix store becomes its bare
/// name (store paths change with every update), and a Nix wrapper's `.name-wrapped` its name.
fn process_command(pid: i32) -> Option<Vec<String>> {
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let mut args: Vec<String> = cmdline
        .split(|&b| b == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();

    let program = args.first_mut()?;
    *program = clean_program(program);
    // An X11 window's process is the bridge, not the app.
    if program == "xwayland-satellite" {
        return None;
    }
    Some(args)
}

fn clean_program(program: &str) -> String {
    if !program.starts_with("/nix/store/") {
        return program.to_owned();
    }
    let name = Path::new(program)
        .file_name()
        .map_or_else(|| program.to_owned(), |n| n.to_string_lossy().into_owned());
    name.strip_prefix('.')
        .and_then(|n| n.strip_suffix("-wrapped"))
        .map_or(name.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(app_id: &str) -> Slot {
        Slot {
            window: TetherWindow {
                command: vec![app_id.to_owned()],
                app_id: Some(app_id.to_owned()),
                ..Default::default()
            },
            claimed: None,
        }
    }

    fn load(id: u64, slots: Vec<Slot>) -> Load {
        Load {
            id,
            started: Instant::now(),
            anchor: None,
            slots,
            ties: Vec::new(),
        }
    }

    #[test]
    fn names_resolve_under_the_folder() {
        let dir = directory().unwrap();
        assert_eq!(resolve("work/dev").unwrap(), dir.join("work/dev.json"));
        assert_eq!(resolve("dev.json").unwrap(), dir.join("dev.json"));
        assert_eq!(resolve("/tmp/x.json").unwrap(), PathBuf::from("/tmp/x.json"));
        assert!(resolve("../escape").is_err());
        assert!(resolve("").is_err());
    }

    #[test]
    fn the_tag_wins_over_the_app_id() {
        let loads = [load(1, vec![slot("foot"), slot("foot")])];
        assert_eq!(find_slot(&loads, Some("1:1"), Some("foot")), Some((0, 1)));
        assert_eq!(find_slot(&loads, None, Some("foot")), Some((0, 0)));
        assert_eq!(find_slot(&loads, None, Some("kitty")), None);
        // A tag from a load that is gone falls back to the app id.
        assert_eq!(find_slot(&loads, Some("7:0"), Some("foot")), Some((0, 0)));
    }

    #[test]
    fn templates_are_checked() {
        let mut template = TetherTemplate {
            windows: vec![
                TetherWindow {
                    command: vec!["foot".into()],
                    ..Default::default()
                };
                2
            ],
            ties: vec![[0, 1]],
        };
        assert!(validate(&template).is_ok());
        template.ties = vec![[0, 2]];
        assert!(validate(&template).is_err());
        template.ties = vec![[1, 1]];
        assert!(validate(&template).is_err());
        template.ties.clear();
        template.windows[0].command.clear();
        assert!(validate(&template).is_err());
    }

    #[test]
    fn nix_store_programs_lose_their_path() {
        assert_eq!(
            clean_program("/nix/store/abc-firefox-1/bin/.firefox-wrapped"),
            "firefox"
        );
        assert_eq!(clean_program("/nix/store/abc-foot/bin/foot"), "foot");
        assert_eq!(clean_program("/usr/bin/foot"), "/usr/bin/foot");
    }
}
