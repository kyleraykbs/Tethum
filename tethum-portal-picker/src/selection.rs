//! What the user picked in the dialog, and what the dialog is asked to show.
//!
//! The backend and the dialog are separate processes (the backend is a plain D-Bus service, the
//! dialog is a GTK app), so the two talk in JSON: a [`PickRequest`] goes to the dialog's stdin, a
//! [`Selection`] comes back on its stdout.

use std::io::Read;

use serde::{Deserialize, Serialize};

/// Default stream resolution for a box, in stream pixels.
///
/// Matches `tethum::screencasting::CAST_RESOLUTION`; the backend clamps whatever the user types to
/// the same bounds tethum uses.
pub const DEFAULT_RESOLUTION: (i32, i32) = (1280, 720);
/// Default frame rate for a box.
pub const DEFAULT_FRAME_RATE: u32 = 60;

/// Smallest and largest side the resolution field accepts; tethum clamps again on its side.
const MIN_SIDE: i32 = 16;
const MAX_SIDE: i32 = 16384;
const MIN_FRAME_RATE: u32 = 1;
const MAX_FRAME_RATE: u32 = 500;

/// A monitor the user can share.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MonitorEntry {
    /// Connector name, e.g. `HDMI-A-1` (what `RecordMonitor` wants).
    pub connector: String,
    /// Human-readable description, e.g. `Microstep MSI MP243L 24"`.
    pub name: String,
    /// Logical size in the compositor's coordinates.
    pub size: (i32, i32),
}

/// A window the user can share.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowEntry {
    /// Window id (what `RecordWindow` wants).
    pub id: u64,
    pub title: String,
    pub app_id: String,
}

/// Everything the dialog needs to display.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PickRequest {
    /// Source types the client asked for (1 monitor, 2 window, 4 virtual); 0 means unspecified.
    ///
    /// Box is offered regardless (it is the fork's own source), while Window/Display follow the
    /// mask, like GNOME's picker does.
    #[serde(default)]
    pub types: u32,
    /// Resolution a fresh box starts at.
    pub resolution: (i32, i32),
    /// Frame rate a fresh box starts at.
    pub frame_rate: u32,
    pub monitors: Vec<MonitorEntry>,
    pub windows: Vec<WindowEntry>,
}

impl Default for PickRequest {
    fn default() -> Self {
        Self {
            types: 0,
            resolution: DEFAULT_RESOLUTION,
            frame_rate: DEFAULT_FRAME_RATE,
            monitors: Vec::new(),
            windows: Vec::new(),
        }
    }
}

/// What the user chose.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Selection {
    /// A box: a viewport on the ocean, streamed at this resolution and frame rate.
    Box {
        resolution: (i32, i32),
        frame_rate: u32,
    },
    /// A whole monitor.
    Monitor { connector: String },
    /// A single window.
    Window { id: u64 },
}

impl PickRequest {
    /// Whether the client will accept a window source.
    pub fn allows_window(&self) -> bool {
        self.types == 0 || self.types & 2 != 0
    }

    /// Whether the client will accept a monitor source.
    pub fn allows_monitor(&self) -> bool {
        self.types == 0 || self.types & 1 != 0
    }

    /// Reads a request from a reader (the dialog's stdin), falling back to defaults.
    pub fn read(reader: impl Read) -> anyhow::Result<Self> {
        let request: Self = serde_json::from_reader(reader)?;
        Ok(request.clamped())
    }

    /// Clamps the incoming box defaults to what a stream can actually carry.
    fn clamped(mut self) -> Self {
        self.resolution = clamp_resolution(self.resolution.0, self.resolution.1);
        self.frame_rate = self.frame_rate.clamp(MIN_FRAME_RATE, MAX_FRAME_RATE);
        self
    }
}

impl Selection {
    /// Parses a `WxH` resolution typed into the field.
    pub fn parse_resolution(text: &str) -> Option<(i32, i32)> {
        let (width, height) = text.trim().split_once(['x', 'X', '×', '*'])?;
        let width = width.trim().parse::<i32>().ok()?;
        let height = height.trim().parse::<i32>().ok()?;
        if width <= 0 || height <= 0 {
            return None;
        }
        Some((width, height))
    }
}

/// Clamps a resolution to what a consumer can encode: sane bounds, even sides.
pub fn clamp_resolution(width: i32, height: i32) -> (i32, i32) {
    let clamp = |side: i32| side.clamp(MIN_SIDE, MAX_SIDE) & !1;
    (clamp(width), clamp(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_field_parses_and_clamps() {
        assert_eq!(Selection::parse_resolution("1920x1080"), Some((1920, 1080)));
        assert_eq!(
            Selection::parse_resolution(" 1280 × 720 "),
            Some((1280, 720))
        );
        assert_eq!(Selection::parse_resolution("2560*1440"), Some((2560, 1440)));
        assert_eq!(Selection::parse_resolution("nonsense"), None);
        assert_eq!(Selection::parse_resolution("0x720"), None);

        assert_eq!(clamp_resolution(1920, 1080), (1920, 1080));
        // Even sides, so encoders stay happy; garbage does not reach the compositor unclamped.
        assert_eq!(clamp_resolution(1919, 1081), (1918, 1080));
        assert_eq!(clamp_resolution(0, -5), (MIN_SIDE, MIN_SIDE));
        assert_eq!(clamp_resolution(i32::MAX, i32::MIN), (MAX_SIDE, MIN_SIDE));
    }

    #[test]
    fn tab_availability_follows_the_requested_types() {
        let request = |types| PickRequest {
            types,
            ..Default::default()
        };

        // Unspecified: everything is offered.
        assert!(request(0).allows_window() && request(0).allows_monitor());
        // Monitors only: no Window tab.
        assert!(request(1).allows_monitor() && !request(1).allows_window());
        // Windows only: no Display tab.
        assert!(request(2).allows_window() && !request(2).allows_monitor());
        // Everything.
        assert!(request(7).allows_window() && request(7).allows_monitor());
    }

    #[test]
    fn selection_and_request_round_trip_as_json() {
        let selection = Selection::Box {
            resolution: (1920, 1080),
            frame_rate: 30,
        };
        let json = serde_json::to_string(&selection).unwrap();
        assert_eq!(
            json,
            r#"{"kind":"box","resolution":[1920,1080],"frame_rate":30}"#
        );
        assert_eq!(serde_json::from_str::<Selection>(&json).unwrap(), selection);

        let request: PickRequest = serde_json::from_str(
            r#"{"resolution":[1921,721],"frame_rate":0,"monitors":[],"windows":[]}"#,
        )
        .unwrap();
        let request = request.clamped();
        assert_eq!(request.resolution, (1920, 720));
        assert_eq!(request.frame_rate, MIN_FRAME_RATE);
    }
}
