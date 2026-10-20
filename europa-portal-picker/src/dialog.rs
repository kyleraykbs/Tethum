//! The picker dialog: a Box tab (default), plus Window and Display.
//!
//! Runs as its own process with a [`PickRequest`] on stdin; writes the chosen [`Selection`] as JSON
//! to stdout and exits 0 on Share, or exits 1 on Cancel/close. The backend spawns it, so this file
//! has no D-Bus dependencies at all.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::Orientation;

use crate::selection::{clamp_resolution, PickRequest, Selection};

const RESOLUTION_PRESETS: [(i32, i32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];
const FRAME_RATE_PRESETS: [u32; 3] = [30, 60, 120];
const CUSTOM: &str = "Custom";

/// Shows the dialog and returns the selection, or `None` if the user cancelled.
pub fn run(request: PickRequest) -> anyhow::Result<Option<Selection>> {
    let app = adw::Application::builder()
        .application_id("dev.europa.PortalPicker")
        .build();

    let result: Rc<RefCell<Option<Selection>>> = Rc::new(RefCell::new(None));

    app.connect_activate({
        let result = result.clone();
        move |app| {
            let window = build_window(app, request.clone(), result.clone());
            window.present();
        }
    });

    app.run_with_args::<&str>(&[]);

    let selection = result.borrow().clone();
    Ok(selection)
}

/// The widgets whose state decides what is being shared.
#[derive(Clone)]
struct Controls {
    stack: adw::ViewStack,
    share: gtk::Button,
    resolution_preset: gtk::DropDown,
    resolution_entry: gtk::Entry,
    frame_rate_preset: gtk::DropDown,
    frame_rate_spin: gtk::SpinButton,
    selected_window: Rc<RefCell<Option<u64>>>,
    selected_monitor: Rc<RefCell<Option<String>>>,
    choice: Rc<RefCell<Option<Selection>>>,
}

impl Controls {
    /// The visible tab owns the meaning of its controls: Box derives it, Window/Display take the
    /// selected row. No valid source on the visible tab means Share stays disabled.
    fn refresh(&self) {
        let choice = match self.stack.visible_child_name().as_deref() {
            Some("window") => self
                .selected_window
                .borrow()
                .map(|id| Selection::Window { id }),
            Some("display") => self
                .selected_monitor
                .borrow()
                .clone()
                .map(|connector| Selection::Monitor { connector }),
            _ => self.box_selection(),
        };

        self.share.set_sensitive(choice.is_some());
        *self.choice.borrow_mut() = choice;
    }

    fn box_selection(&self) -> Option<Selection> {
        let resolution = match RESOLUTION_PRESETS.get(self.resolution_preset.selected() as usize) {
            Some(preset) => *preset,
            None => Selection::parse_resolution(&self.resolution_entry.text())?,
        };
        let frame_rate = match FRAME_RATE_PRESETS.get(self.frame_rate_preset.selected() as usize) {
            Some(preset) => *preset,
            None => self.frame_rate_spin.value() as u32,
        };

        let (width, height) = resolution;
        Some(Selection::Box {
            resolution: clamp_resolution(width, height),
            frame_rate: frame_rate.clamp(1, 500),
        })
    }

    /// Shows the custom fields only where "Custom" is selected.
    fn sync_custom_fields(&self) {
        self.resolution_entry
            .set_visible(self.resolution_preset.selected() as usize == RESOLUTION_PRESETS.len());
        self.frame_rate_spin
            .set_visible(self.frame_rate_preset.selected() as usize == FRAME_RATE_PRESETS.len());
    }
}

fn build_window(
    app: &adw::Application,
    request: PickRequest,
    result: Rc<RefCell<Option<Selection>>>,
) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Share Screen")
        .default_width(760)
        .default_height(520)
        .build();

    let share = gtk::Button::with_label("Share");
    share.add_css_class("suggested-action");
    share.set_sensitive(false);
    let cancel = gtk::Button::with_label("Cancel");

    let top = gtk::Box::new(Orientation::Horizontal, 12);
    top.set_margin_top(12);
    top.set_margin_bottom(6);
    top.set_margin_start(12);
    top.set_margin_end(12);
    top.append(&cancel);
    let title = gtk::Label::new(Some("Share Screen"));
    title.set_hexpand(true);
    title.add_css_class("title-4");
    top.append(&title);
    top.append(&share);

    let stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .halign(gtk::Align::Center)
        .build();

    let (box_page, controls) = build_box_page(&request, &stack, &share);
    let window_page = build_window_page(&request, &controls);
    let display_page = build_display_page(&request, &controls);
    let allows_window = request.allows_window();
    let allows_monitor = request.allows_monitor();

    // Box first: it is the default source. Window/Display follow the client's requested types.
    stack.add_titled_with_icon(&box_page, Some("box"), "Box", "view-grid-symbolic");
    if allows_window {
        stack.add_titled_with_icon(
            &window_page,
            Some("window"),
            "Window",
            "window-new-symbolic",
        );
    }
    if allows_monitor {
        stack.add_titled_with_icon(
            &display_page,
            Some("display"),
            "Display",
            "video-display-symbolic",
        );
    }
    stack.set_visible_child_name("box");

    let hint = gtk::Label::new(Some(
        "An app wants to share your screen. Choose what you'd like to share.",
    ));
    hint.set_margin_top(6);
    hint.set_margin_bottom(6);

    let page = gtk::Box::new(Orientation::Vertical, 6);
    page.append(&hint);
    page.append(&switcher);
    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&stack)
        .build();
    page.append(&scroller);
    page.set_margin_start(12);
    page.set_margin_end(12);
    page.set_margin_bottom(12);

    let layout = gtk::Box::new(Orientation::Vertical, 0);
    layout.append(&top);
    layout.append(&page);
    window.set_content(Some(&layout));

    stack.connect_visible_child_name_notify({
        let controls = controls.clone();
        move |_| controls.refresh()
    });
    controls.refresh();

    share.connect_clicked({
        let controls = controls.clone();
        let window = window.clone();
        move |_| {
            *result.borrow_mut() = controls.choice.borrow().clone();
            window.close();
        }
    });
    cancel.connect_clicked({
        let window = window.clone();
        move |_| window.close()
    });

    window
}

fn build_box_page(
    request: &PickRequest,
    stack: &adw::ViewStack,
    share: &gtk::Button,
) -> (gtk::Widget, Rc<Controls>) {
    let resolution_labels: Vec<String> = RESOLUTION_PRESETS
        .iter()
        .map(|(width, height)| format!("{width} x {height}"))
        .chain([CUSTOM.to_owned()])
        .collect();
    let resolution_refs: Vec<&str> = resolution_labels.iter().map(String::as_str).collect();
    let resolution_preset = gtk::DropDown::from_strings(&resolution_refs);
    let resolution_entry = gtk::Entry::builder()
        .placeholder_text("WxH")
        .width_chars(10)
        .build();

    let frame_rate_labels: Vec<String> = FRAME_RATE_PRESETS
        .iter()
        .map(|rate| format!("{rate} fps"))
        .chain([CUSTOM.to_owned()])
        .collect();
    let frame_rate_refs: Vec<&str> = frame_rate_labels.iter().map(String::as_str).collect();
    let frame_rate_preset = gtk::DropDown::from_strings(&frame_rate_refs);
    let frame_rate_spin = gtk::SpinButton::with_range(1., 500., 1.);

    // Start on the caller's values; fill the custom fields when they aren't a preset.
    if let Some(index) = RESOLUTION_PRESETS
        .iter()
        .position(|preset| *preset == request.resolution)
    {
        resolution_preset.set_selected(index as u32);
    } else {
        resolution_preset.set_selected(RESOLUTION_PRESETS.len() as u32);
        resolution_entry.set_text(&format!(
            "{}x{}",
            request.resolution.0, request.resolution.1
        ));
    }
    if let Some(index) = FRAME_RATE_PRESETS
        .iter()
        .position(|rate| *rate == request.frame_rate)
    {
        frame_rate_preset.set_selected(index as u32);
    } else {
        frame_rate_preset.set_selected(FRAME_RATE_PRESETS.len() as u32);
        frame_rate_spin.set_value(request.frame_rate as f64);
    }

    let controls = Rc::new(Controls {
        stack: stack.clone(),
        share: share.clone(),
        resolution_preset: resolution_preset.clone(),
        resolution_entry: resolution_entry.clone(),
        frame_rate_preset: frame_rate_preset.clone(),
        frame_rate_spin: frame_rate_spin.clone(),
        selected_window: Rc::new(RefCell::new(None)),
        selected_monitor: Rc::new(RefCell::new(None)),
        choice: Rc::new(RefCell::new(None)),
    });
    controls.sync_custom_fields();

    resolution_preset.connect_selected_notify({
        let controls = controls.clone();
        move |_| {
            controls.sync_custom_fields();
            controls.refresh();
        }
    });
    resolution_entry.connect_changed({
        let controls = controls.clone();
        move |_| controls.refresh()
    });
    frame_rate_preset.connect_selected_notify({
        let controls = controls.clone();
        move |_| {
            controls.sync_custom_fields();
            controls.refresh();
        }
    });
    frame_rate_spin.connect_value_changed({
        let controls = controls.clone();
        move |_| controls.refresh()
    });

    let group = adw::PreferencesGroup::builder().title("Box").build();
    group.set_description(Some(
        "Streams a viewport on the ocean at a fixed resolution. Drag or resize the box afterwards; \
         that changes what it frames, never the stream's resolution.",
    ));

    let resolution_row = adw::ActionRow::builder().title("Resolution").build();
    resolution_row.add_suffix(&resolution_preset);
    resolution_row.add_suffix(&resolution_entry);
    let frame_rate_row = adw::ActionRow::builder().title("Frame rate").build();
    frame_rate_row.add_suffix(&frame_rate_preset);
    frame_rate_row.add_suffix(&frame_rate_spin);
    group.add(&resolution_row);
    group.add(&frame_rate_row);

    let page = gtk::Box::new(Orientation::Vertical, 0);
    page.append(&group);
    (page.upcast(), controls)
}

fn build_window_page(request: &PickRequest, controls: &Rc<Controls>) -> gtk::Widget {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .build();
    list.add_css_class("boxed-list");

    for window in &request.windows {
        let row = source_row(&window.title, &window.app_id);
        row.set_widget_name(&window.id.to_string());
        list.append(&row);
    }

    list.connect_row_selected({
        let controls = controls.clone();
        let windows = request.windows.clone();
        move |_, row| {
            let selected = row.and_then(|row| {
                windows
                    .iter()
                    .find(|window| window.id.to_string() == row.widget_name())
                    .map(|window| window.id)
            });
            *controls.selected_window.borrow_mut() = selected;
            controls.refresh();
        }
    });

    let group = adw::PreferencesGroup::builder().title("Window").build();
    group.add(&list);

    let page = gtk::Box::new(Orientation::Vertical, 0);
    page.append(&group);
    page.upcast()
}

fn build_display_page(request: &PickRequest, controls: &Rc<Controls>) -> gtk::Widget {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .build();
    list.add_css_class("boxed-list");

    for monitor in &request.monitors {
        let subtitle = format!(
            "{} · {} x {}",
            monitor.connector, monitor.size.0, monitor.size.1
        );
        let row = source_row(&monitor.name, &subtitle);
        row.set_widget_name(&monitor.connector);
        list.append(&row);
    }

    list.connect_row_selected({
        let controls = controls.clone();
        let monitors = request.monitors.clone();
        move |_, row| {
            let selected = row.and_then(|row| {
                monitors
                    .iter()
                    .find(|monitor| monitor.connector == row.widget_name())
                    .map(|monitor| monitor.connector.clone())
            });
            *controls.selected_monitor.borrow_mut() = selected;
            controls.refresh();
        }
    });

    let group = adw::PreferencesGroup::builder().title("Display").build();
    group.add(&list);

    let page = gtk::Box::new(Orientation::Vertical, 0);
    page.append(&group);
    page.upcast()
}

fn source_row(title: &str, subtitle: &str) -> gtk::ListBoxRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable(true)
        .build();
    let list_row = gtk::ListBoxRow::new();
    list_row.set_child(Some(&row));
    list_row
}
