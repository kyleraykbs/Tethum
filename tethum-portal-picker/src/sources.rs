//! What the user can share: monitors from `org.gnome.Mutter.DisplayConfig`, windows from
//! `org.gnome.Shell.Introspect` (both provided by tethum, like they are by GNOME's shell/mutter).

use std::collections::HashMap;

use anyhow::Context as _;
use zbus::zvariant::{OwnedValue, Type};
use zbus::Connection;

use crate::selection::{MonitorEntry, WindowEntry};

/// A connected monitor, in mutter's `GetCurrentState` shape.
#[derive(Debug, serde::Deserialize, Type)]
struct MonitorInfo {
    /// `(connector, vendor, product, serial)`.
    names: (String, String, String, String),
    /// Supported modes; mutter lists the switchable (current) one first.
    modes: Vec<ModeInfo>,
    #[allow(dead_code)]
    properties: HashMap<String, OwnedValue>,
}

/// One display mode, in mutter's shape.
#[derive(Debug, serde::Deserialize, Type)]
struct ModeInfo {
    #[allow(dead_code)]
    id: String,
    width: i32,
    height: i32,
    #[allow(dead_code)]
    refresh_rate: f64,
    #[allow(dead_code)]
    preferred_scale: f64,
    #[allow(dead_code)]
    supported_scales: Vec<f64>,
    #[allow(dead_code)]
    properties: HashMap<String, OwnedValue>,
}

/// A logical monitor; only needed to fill out the `GetCurrentState` tuple.
#[derive(Debug, serde::Deserialize, Type)]
struct LogicalMonitorInfo {
    #[allow(dead_code)]
    x: i32,
    #[allow(dead_code)]
    y: i32,
    #[allow(dead_code)]
    scale: f64,
    #[allow(dead_code)]
    transform: u32,
    #[allow(dead_code)]
    is_primary: bool,
    #[allow(dead_code)]
    monitors: Vec<(String, String, String, String)>,
    #[allow(dead_code)]
    properties: HashMap<String, OwnedValue>,
}

/// A window from `org.gnome.Shell.Introspect`.
#[derive(Debug, serde::Deserialize, Type)]
#[zvariant(signature = "dict")]
struct WindowInfo {
    title: String,
    #[zvariant(rename = "app-id")]
    app_id: String,
}

/// Enumerates connected monitors, with the connector names `RecordMonitor` wants.
pub async fn monitors(conn: &Connection) -> anyhow::Result<Vec<MonitorEntry>> {
    let reply: (
        u32,
        Vec<MonitorInfo>,
        Vec<LogicalMonitorInfo>,
        HashMap<String, OwnedValue>,
    ) = conn
        .call_method(
            Some("org.gnome.Mutter.DisplayConfig"),
            "/org/gnome/Mutter/DisplayConfig",
            Some("org.gnome.Mutter.DisplayConfig"),
            "GetCurrentState",
            &(),
        )
        .await
        .context("error reading the display configuration")?
        .body()
        .deserialize()
        .context("error parsing the display configuration")?;

    let mut entries = Vec::new();
    for monitor in reply.1 {
        let (connector, _, product, _) = monitor.names;
        let size = monitor
            .modes
            .first()
            .map(|mode| (mode.width, mode.height))
            .unwrap_or_default();

        let name = if product.is_empty() {
            connector.clone()
        } else {
            format!("{product} ({connector})")
        };

        entries.push(MonitorEntry {
            connector,
            name,
            size,
        });
    }

    Ok(entries)
}

/// Enumerates shareable windows.
pub async fn windows(conn: &Connection) -> anyhow::Result<Vec<WindowEntry>> {
    let windows: HashMap<u64, WindowInfo> = conn
        .call_method(
            Some("org.gnome.Shell.Introspect"),
            "/org/gnome/Shell/Introspect",
            Some("org.gnome.Shell.Introspect"),
            "GetWindows",
            &(),
        )
        .await
        .context("error reading the window list")?
        .body()
        .deserialize()
        .context("error parsing the window list")?;

    let mut entries: Vec<WindowEntry> = windows
        .into_iter()
        .map(|(id, window)| WindowEntry {
            id,
            title: window.title,
            app_id: window.app_id,
        })
        .filter(|window| !window.title.is_empty())
        .collect();
    entries.sort_by(|a, b| (&a.app_id, &a.title).cmp(&(&b.app_id, &b.title)));

    Ok(entries)
}
