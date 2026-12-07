//! Shared widget helpers.

use std::{cell::RefCell, rc::Rc, time::Duration};

use adw::prelude::*;
use gtk::{Align, Orientation, accessible::Property, gdk, glib};
use kestrel::text_lines::{LineDirection, continue_list, move_lines};

/// How long a spin value must stay put before it is saved. A save rebuilds the
/// page, and a rebuild during a click left the old button repeating its step;
/// this matches GTK's delay before a held button starts repeating.
const SPIN_SETTLE_DELAY: Duration = Duration::from_millis(500);

type PendingSpin = Rc<RefCell<Option<glib::SourceId>>>;

/// Calls `commit` with a spin row's value once it stops changing.
pub(super) fn on_spin_row_settled(row: &adw::SpinRow, commit: impl Fn(f64) + 'static) {
    let commit: Rc<dyn Fn(f64)> = Rc::new(commit);
    let pending = PendingSpin::default();
    row.connect_value_notify(move |spin| settle_spin(&pending, &commit, spin.value()));
}

/// Calls `commit` with a spin button's value once it stops changing.
pub(super) fn on_spin_button_settled(button: &gtk::SpinButton, commit: impl Fn(f64) + 'static) {
    let commit: Rc<dyn Fn(f64)> = Rc::new(commit);
    let pending = PendingSpin::default();
    button.connect_value_changed(move |spin| settle_spin(&pending, &commit, spin.value()));
}

fn settle_spin(pending: &PendingSpin, commit: &Rc<dyn Fn(f64)>, value: f64) {
    if let Some(source) = pending.borrow_mut().take() {
        source.remove();
    }
    let slot = Rc::clone(pending);
    let commit = Rc::clone(commit);
    let source = glib::timeout_add_local_once(SPIN_SETTLE_DELAY, move || {
        slot.borrow_mut().take();
        commit(value);
    });
    *pending.borrow_mut() = Some(source);
}

/// Blocks searches triggered by programmatic updates.
pub(super) type SearchGuard = std::rc::Rc<std::cell::Cell<bool>>;

/// Rows the sidebar search can hide, with their lowercase keywords.
pub(super) type FilterRows = Vec<(gtk::Widget, String)>;

pub(super) fn connect_line_movement(view: &gtk::TextView) {
    let buffer = view.buffer();
    buffer.set_enable_undo(true);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, state| {
        let direction = match (key, state.contains(gdk::ModifierType::ALT_MASK)) {
            (gdk::Key::Up, true) => LineDirection::Up,
            (gdk::Key::Down, true) => LineDirection::Down,
            _ => return gtk::glib::Propagation::Proceed,
        };
        let text = buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .to_string();
        let selection = buffer
            .selection_bounds()
            .map(|(start, end)| (start.offset() as usize, end.offset() as usize))
            .unwrap_or_else(|| {
                let cursor = buffer.cursor_position().max(0) as usize;
                (cursor, cursor)
            });
        let Some(line_move) = move_lines(&text, selection, direction) else {
            return gtk::glib::Propagation::Stop;
        };

        let mut range_start = buffer.iter_at_offset(line_move.range.0 as i32);
        let mut range_end = buffer.iter_at_offset(line_move.range.1 as i32);
        buffer.begin_user_action();
        buffer.delete(&mut range_start, &mut range_end);
        let mut insert_at = buffer.iter_at_offset(line_move.range.0 as i32);
        buffer.insert(&mut insert_at, &line_move.replacement);
        let new_start = buffer.iter_at_offset(line_move.selection.0 as i32);
        let new_end = buffer.iter_at_offset(line_move.selection.1 as i32);
        buffer.select_range(&new_start, &new_end);
        buffer.end_user_action();
        gtk::glib::Propagation::Stop
    });
    view.add_controller(keys);
}

/// Shift+Return continues, or on an empty item ends, the Markdown list at
/// the cursor; elsewhere it inserts a plain new line.
pub(super) fn connect_list_continuation(view: &gtk::TextView) {
    let buffer = view.buffer();
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |controller, key, _, state| {
        let shift_only = state.contains(gdk::ModifierType::SHIFT_MASK)
            && !state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        if !matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
            || !shift_only
            || buffer.has_selection()
        {
            return gtk::glib::Propagation::Proceed;
        }
        let text = buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .to_string();
        let cursor = buffer.cursor_position().max(0) as usize;
        let Some(continuation) = continue_list(&text, cursor) else {
            return gtk::glib::Propagation::Proceed;
        };
        let mut range_start = buffer.iter_at_offset(continuation.range.0 as i32);
        let mut range_end = buffer.iter_at_offset(continuation.range.1 as i32);
        buffer.begin_user_action();
        buffer.delete(&mut range_start, &mut range_end);
        let mut insert_at = buffer.iter_at_offset(continuation.range.0 as i32);
        buffer.insert(&mut insert_at, &continuation.replacement);
        buffer.place_cursor(&buffer.iter_at_offset(continuation.cursor as i32));
        buffer.end_user_action();
        if let Some(view) = controller.widget().and_downcast::<gtk::TextView>() {
            view.scroll_mark_onscreen(&buffer.get_insert());
        }
        gtk::glib::Propagation::Stop
    });
    view.add_controller(keys);
}

pub(super) fn icon_button(icon: &str, label: &str, sensitive: bool) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .valign(Align::Center)
        .sensitive(sensitive)
        .tooltip_text(label)
        .build();
    button.add_css_class("flat");
    button.update_property(&[Property::Label(label)]);
    button
}

/// Asks for a path with the desktop's file dialog; `save` picks a destination.
/// The dialog keeps itself alive until the user answers.
pub(super) fn choose_path(
    window: &adw::ApplicationWindow,
    title: &str,
    accept: &str,
    initial_name: Option<&str>,
    save: bool,
    on_path: impl FnOnce(std::path::PathBuf) + 'static,
) {
    let dialog = gtk::FileDialog::builder()
        .title(title)
        .accept_label(accept)
        .modal(true)
        .build();
    if let Some(name) = initial_name {
        dialog.set_initial_name(Some(name));
    }
    let callback = move |result: Result<gtk::gio::File, gtk::glib::Error>| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            on_path(path);
        }
    };
    if save {
        dialog.save(Some(window), gtk::gio::Cancellable::NONE, callback);
    } else {
        dialog.open(Some(window), gtk::gio::Cancellable::NONE, callback);
    }
}

/// Adds a compact in-place enable action for a switchable feature.
pub(super) fn turn_on_row(
    turn_on: &kestrel::TurnOnViewModel,
    commands: &async_channel::Sender<kestrel::ApplicationCommand>,
) -> adw::ActionRow {
    let row = plain_row()
        .title(&turn_on.title)
        .subtitle(&turn_on.description)
        .subtitle_lines(0)
        .build();
    let button = gtk::Button::with_label("Turn on");
    button.add_css_class("suggested-action");
    button.set_valign(Align::Center);
    let feature_id = turn_on.feature_id.clone();
    let sender = commands.clone();
    button.connect_clicked(move |_| {
        let _ = sender.try_send(kestrel::ApplicationCommand::Features(
            kestrel::FeaturesCommand::SetFeatureEnabled {
                feature_id: feature_id.clone(),
                enabled: true,
            },
        ));
    });
    row.add_suffix(&button);
    row
}

/// Rows show runtime text (device names, clipboard previews, remediation with
/// `<id>` or `&`). `use-markup` is cleared before any text is set; a GTK builder
/// would apply the text first and parse it as markup once.
#[derive(Default)]
pub(super) struct PlainRow {
    title: String,
    subtitle: Option<String>,
    subtitle_lines: Option<i32>,
    sensitive: Option<bool>,
}

pub(super) fn plain_row() -> PlainRow {
    PlainRow::default()
}

impl PlainRow {
    pub(super) fn title(mut self, title: impl AsRef<str>) -> Self {
        title.as_ref().clone_into(&mut self.title);
        self
    }

    pub(super) fn subtitle(mut self, subtitle: impl AsRef<str>) -> Self {
        self.subtitle = Some(subtitle.as_ref().to_owned());
        self
    }

    pub(super) fn subtitle_lines(mut self, lines: i32) -> Self {
        self.subtitle_lines = Some(lines);
        self
    }

    pub(super) fn sensitive(mut self, sensitive: bool) -> Self {
        self.sensitive = Some(sensitive);
        self
    }

    pub(super) fn build(self) -> adw::ActionRow {
        let row = adw::ActionRow::builder().use_markup(false).build();
        row.set_title(&self.title);
        if let Some(subtitle) = &self.subtitle {
            row.set_subtitle(subtitle);
        }
        if let Some(lines) = self.subtitle_lines {
            row.set_subtitle_lines(lines);
        }
        if let Some(sensitive) = self.sensitive {
            row.set_sensitive(sensitive);
        }
        row
    }
}

pub(super) fn configure_wrapping_label(label: &gtk::Label) {
    label.set_halign(Align::Start);
    label.set_wrap(true);
    label.set_xalign(0.0);
    label.set_hexpand(true);
}

/// A row whose controls sit on their own line below the title and description,
/// so several buttons never squeeze the text into a narrow column.
pub(super) fn stacked_row(
    title: &str,
    subtitle: &str,
    controls: &impl IsA<gtk::Widget>,
) -> adw::PreferencesRow {
    stacked_row_body(title, subtitle, None, false, controls)
}

/// A stacked row whose description is a rejected value, styled as an error.
pub(super) fn stacked_row_error(
    title: &str,
    subtitle: &str,
    controls: &impl IsA<gtk::Widget>,
) -> adw::PreferencesRow {
    stacked_row_body(title, subtitle, None, true, controls)
}

/// A stacked row whose thumbnail sits beside the text, so a picture does not
/// narrow the title either.
pub(super) fn stacked_row_with_prefix(
    title: &str,
    subtitle: &str,
    prefix: &impl IsA<gtk::Widget>,
    controls: &impl IsA<gtk::Widget>,
) -> adw::PreferencesRow {
    stacked_row_body(title, subtitle, Some(prefix.upcast_ref()), false, controls)
}

fn stacked_row_body(
    title: &str,
    subtitle: &str,
    prefix: Option<&gtk::Widget>,
    error: bool,
    controls: &impl IsA<gtk::Widget>,
) -> adw::PreferencesRow {
    let row = adw::PreferencesRow::builder()
        .title(title)
        .activatable(false)
        .build();
    let content = gtk::Box::new(Orientation::Vertical, 4);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.set_hexpand(true);
    let heading = gtk::Label::new(Some(title));
    configure_wrapping_label(&heading);
    let description = gtk::Label::new(Some(subtitle));
    configure_wrapping_label(&description);
    description.add_css_class("caption");
    if error {
        description.add_css_class("error");
    } else {
        description.add_css_class("dim-label");
    }
    content.append(&heading);
    content.append(&description);
    // Fill, so a wrapping control is measured for the width it is given and
    // its extra lines grow the row.
    controls.set_halign(Align::Fill);
    controls.set_margin_top(6);
    content.append(controls);
    match prefix {
        Some(prefix) => {
            prefix.set_valign(Align::Start);
            let line = gtk::Box::new(Orientation::Horizontal, 12);
            line.append(prefix);
            line.append(&content);
            row.set_child(Some(&line));
        }
        None => row.set_child(Some(&content)),
    }
    row
}

/// A row of buttons that wraps onto more lines in a narrow window instead of
/// setting the row's minimum width.
pub(super) fn action_box(actions: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .min_children_per_line(1)
        .max_children_per_line(actions.max(1))
        .homogeneous(false)
        .build()
}
