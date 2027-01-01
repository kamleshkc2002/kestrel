//! Floating command bar and quick panel surfaces.
//!
//! Each surface is an undecorated window: a layer-shell overlay where the
//! compositor offers one, otherwise a normal window. Closing it destroys the
//! window, and the compositor or window manager refocuses the previous one.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::{command_bar::color_swatch, widgets::plain_row};
use adw::prelude::*;
use async_channel::Sender;
use gtk::{
    AccessibleAnnouncementPriority, Orientation,
    accessible::{Property, Relation},
    gdk, glib,
};
use kestrel::{
    ApplicationCommand, CommandBarCommand, CommandBarViewModel, FocusTarget, SwitcherDirection,
    WindowHandle, WindowSwitcherCommand, WindowSwitcherViewModel,
};
use kestrel_services::command_bar::{
    ConfirmKey, ConfirmationInput, ConfirmationOutcome, ConfirmationState, DestructiveAction,
};

use crate::layer_shell::{self, SurfacePlacement};

const COMMAND_BAR_WIDTH: i32 = 640;
const QUICK_PANEL_WIDTH: i32 = 440;
const WINDOW_SWITCHER_WIDTH: i32 = 520;
const MAX_RESULTS_HEIGHT: i32 = 360;
const COMMAND_BAR_HINT: &str = "Up and Down select · Return runs (destructive actions ask first) · Shift+Return pastes a clipboard entry · Escape closes";
const CONFIRMATION_HINT: &str =
    "Confirmation required · Return confirms after release · Escape cancels";
/// Focus may leave briefly when input devices change; dismissal waits this long.
const DISMISS_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// One quick-panel tool, resolved by the controller.
pub struct QuickPanelEntry {
    pub id: String,
    pub description: String,
    /// Why the tool cannot run now, with remediation.
    pub gate: Option<String>,
    pub command: ApplicationCommand,
}

pub struct FloatingSurface {
    pub kind: FocusTarget,
    pub window: gtk::Window,
    status: gtk::Label,
    results: gtk::ListBox,
    /// The scroll container holding `results`, used to keep the selected row
    /// visible when the window switcher is taller than its viewport.
    scroll: gtk::ScrolledWindow,
    /// Result IDs in row order; empty for the quick panel and gated bar.
    result_ids: Rc<RefCell<Vec<String>>>,
    /// Destructive requirements in the same row order as `result_ids`.
    result_destructive: Rc<RefCell<Vec<Option<DestructiveAction>>>>,
    /// Window handles in row order for the window switcher.
    switcher_handles: Rc<RefCell<Vec<WindowHandle>>>,
    /// What the switcher last announced, so unchanged states stay quiet.
    switcher_announced: RefCell<Option<SwitcherAnnounced>>,
    /// Cancels a pending scroll when the selection moves again.
    switcher_scroll_generation: Rc<Cell<u64>>,
    /// The running smooth-scroll animation, stopped when the selection moves.
    switcher_scroll_animation: Rc<RefCell<Option<adw::TimedAnimation>>>,
    /// Confirmations and key-repeat tracking for the command bar.
    bar: Option<Rc<BarUi>>,
    /// The query the status line describes, so ticks keep a run outcome.
    query: RefCell<String>,
    /// Why the command bar cannot search, shown in place of the hint.
    unavailable: Option<String>,
}

/// The switcher state last sent to screen readers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SwitcherAnnounced {
    selected: Option<WindowHandle>,
    entries: usize,
    status: String,
}

impl FloatingSurface {
    /// Opens the command bar; `gate` replaces search with remediation.
    pub fn command_bar(
        application: &adw::Application,
        parent: Option<&gtk::Window>,
        startup_id: Option<&str>,
        commands: &Sender<ApplicationCommand>,
        model: &CommandBarViewModel,
        gate: Option<&str>,
    ) -> Self {
        let window = surface_window(
            application,
            parent,
            "Kestrel command bar",
            "kestrel-command-bar",
            COMMAND_BAR_WIDTH,
        );
        let root = surface_root(&window);
        let status = status_label(gate.unwrap_or(COMMAND_BAR_HINT));
        let (results, scroll) = results_list(&root);
        let result_ids = Rc::new(RefCell::new(Vec::new()));
        let result_destructive = Rc::new(RefCell::new(Vec::new()));
        let mut surface = Self {
            kind: FocusTarget::CommandBar,
            window,
            status,
            results,
            scroll,
            result_ids,
            result_destructive,
            switcher_handles: Rc::new(RefCell::new(Vec::new())),
            switcher_announced: RefCell::new(None),
            switcher_scroll_generation: Rc::new(Cell::new(0)),
            switcher_scroll_animation: Rc::new(RefCell::new(None)),
            bar: None,
            query: RefCell::new(String::new()),
            unavailable: gate.map(str::to_owned),
        };

        if gate.is_some() {
            root.prepend(&surface.status);
            surface.results.set_visible(false);
            surface.window.set_child(Some(&root));
            add_escape_close(&surface.window);
            present(&surface.window, startup_id);
            return surface;
        }

        let query = gtk::SearchEntry::builder()
            .placeholder_text("Search actions, snippets, and clipboard")
            .hexpand(true)
            .build();
        query.update_property(&[Property::Label("Command bar search")]);
        let panel = confirmation_panel();
        root.prepend(&panel.panel);
        root.prepend(&surface.status);
        root.prepend(&query);
        surface.window.set_child(Some(&root));

        let bar = Rc::new(BarUi {
            machine: RefCell::new(ConfirmationState::default()),
            window: surface.window.downgrade(),
            query: query.clone(),
            panel: panel.panel,
            action: panel.action,
            effect: panel.effect,
            confirm: panel.confirm,
            cancel: panel.cancel,
            status: surface.status.clone(),
            status_before_prompt: RefCell::new(None),
            results: surface.results.clone(),
            ids: Rc::clone(&surface.result_ids),
            destructive: Rc::clone(&surface.result_destructive),
            commands: commands.clone(),
        });
        surface.bar.replace(Rc::clone(&bar));

        let bar_query = Rc::downgrade(&bar);
        let sender = commands.clone();
        query.connect_search_changed(move |entry| {
            if let Some(bar) = bar_query.upgrade() {
                bar.query_changed();
            }
            let _ = sender.try_send(ApplicationCommand::CommandBar(CommandBarCommand::Query(
                entry.text().to_string(),
            )));
        });

        let bar_rows = Rc::downgrade(&bar);
        surface.results.connect_row_activated(move |_, row| {
            if let Some(bar) = bar_rows.upgrade() {
                bar.activate_index(row.index());
            }
        });

        let confirm_click = Rc::downgrade(&bar);
        bar.confirm.connect_clicked(move |_| {
            if let Some(bar) = confirm_click.upgrade() {
                bar.confirm_clicked();
            }
        });
        let cancel_click = Rc::downgrade(&bar);
        bar.cancel.connect_clicked(move |_| {
            if let Some(bar) = cancel_click.upgrade() {
                bar.cancel_clicked();
            }
        });

        let bar_focus = Rc::downgrade(&bar);
        surface.window.connect_is_active_notify(move |window| {
            if window.is_active() {
                return;
            }
            if let Some(bar) = bar_focus.upgrade() {
                bar.focus_lost();
            }
        });

        let bar_close = Rc::downgrade(&bar);
        surface.window.connect_close_request(move |_| {
            if let Some(bar) = bar_close.upgrade() {
                bar.closed();
            }
            glib::Propagation::Proceed
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let results_handle = surface.results.clone();
        let bar_key = Rc::downgrade(&bar);
        let weak_window = surface.window.downgrade();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(bar) = bar_key.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            match key {
                gdk::Key::Down => {
                    if !bar.prompt_open() {
                        move_selection(&results_handle, 1);
                    }
                }
                gdk::Key::n if control => {
                    if !bar.prompt_open() {
                        move_selection(&results_handle, 1);
                    }
                }
                gdk::Key::Up => {
                    if !bar.prompt_open() {
                        move_selection(&results_handle, -1);
                    }
                }
                gdk::Key::p if control => {
                    if !bar.prompt_open() {
                        move_selection(&results_handle, -1);
                    }
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    let confirm_key = if key == gdk::Key::KP_Enter {
                        ConfirmKey::KeypadEnter
                    } else {
                        ConfirmKey::Return
                    };
                    if !bar.prompt_open() && shift {
                        let index = results_handle.selected_row().map_or(0, |row| row.index());
                        if !bar.selected_is_destructive(index) {
                            run_result_paste(&bar.commands, &bar.ids, index);
                            return glib::Propagation::Stop;
                        }
                    }
                    let on_cancel = bar.prompt_open()
                        && weak_window
                            .upgrade()
                            .and_then(|window| GtkWindowExt::focus(&window))
                            .is_some_and(|focus| focus.eq(bar.cancel.upcast_ref::<gtk::Widget>()));
                    if on_cancel {
                        bar.cancel_clicked();
                    } else {
                        bar.key_pressed(confirm_key);
                    }
                }
                gdk::Key::Escape => {
                    if !bar.escape() {
                        if let Some(window) = weak_window.upgrade() {
                            window.close();
                        }
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        let bar_release = Rc::downgrade(&bar);
        keys.connect_key_released(move |_, key, _, _| {
            let confirm_key = match key {
                gdk::Key::Return => ConfirmKey::Return,
                gdk::Key::KP_Enter => ConfirmKey::KeypadEnter,
                _ => return,
            };
            if let Some(bar) = bar_release.upgrade() {
                bar.key_released(confirm_key);
            }
        });
        surface.window.add_controller(keys);

        surface.set_command_bar(model);
        // Focus before mapping so the first typed key reaches the field.
        GtkWindowExt::set_focus(&surface.window, Some(&query));
        present(&surface.window, startup_id);
        surface
    }

    /// Opens the favorites palette in saved order.
    pub fn quick_panel(
        application: &adw::Application,
        parent: Option<&gtk::Window>,
        startup_id: Option<&str>,
        commands: &Sender<ApplicationCommand>,
        entries: Vec<QuickPanelEntry>,
    ) -> Self {
        let window = surface_window(
            application,
            parent,
            "Kestrel quick panel",
            "kestrel-quick-panel",
            QUICK_PANEL_WIDTH,
        );
        let root = surface_root(&window);
        let title = gtk::Label::new(Some("Quick panel"));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        root.append(&title);
        let status = status_label(if entries.is_empty() {
            "No favorites yet. Add tools under Settings → Quick panel."
        } else {
            "Return runs the selected tool · Escape closes"
        });
        root.append(&status);
        let (results, scroll) = results_list(&root);
        window.set_child(Some(&root));

        let mut commands_by_row = Vec::with_capacity(entries.len());
        for entry in entries {
            let row = plain_row()
                .title(&entry.description)
                .subtitle(entry.gate.as_deref().unwrap_or(&entry.id))
                .subtitle_lines(0)
                .sensitive(entry.gate.is_none())
                .build();
            row.set_activatable(entry.gate.is_none());
            row.update_property(&[Property::Label(&entry.description)]);
            results.append(&row);
            commands_by_row.push(entry.command);
        }
        let sender = commands.clone();
        let weak_window = window.downgrade();
        results.connect_row_activated(move |_, row| {
            let Some(command) = usize::try_from(row.index())
                .ok()
                .and_then(|index| commands_by_row.get(index))
            else {
                return;
            };
            let _ = sender.try_send(command.clone());
            if let Some(window) = weak_window.upgrade() {
                window.close();
            }
        });
        if let Some(first) = first_sensitive_row(&results) {
            results.select_row(Some(&first));
            GtkWindowExt::set_focus(&window, Some(&first));
        }
        add_escape_close(&window);
        present(&window, startup_id);
        Self {
            kind: FocusTarget::QuickPanel,
            window,
            status,
            results,
            scroll,
            result_ids: Rc::new(RefCell::new(Vec::new())),
            result_destructive: Rc::new(RefCell::new(Vec::new())),
            switcher_handles: Rc::new(RefCell::new(Vec::new())),
            switcher_announced: RefCell::new(None),
            switcher_scroll_generation: Rc::new(Cell::new(0)),
            switcher_scroll_animation: Rc::new(RefCell::new(None)),
            bar: None,
            query: RefCell::new(String::new()),
            unavailable: None,
        }
    }

    /// Opens the floating window switcher list.
    pub fn window_switcher(
        application: &adw::Application,
        parent: Option<&gtk::Window>,
        startup_id: Option<&str>,
        commands: &Sender<ApplicationCommand>,
        model: &WindowSwitcherViewModel,
        gate: Option<&str>,
    ) -> Self {
        let window = surface_window(
            application,
            parent,
            "Kestrel window switcher",
            "kestrel-window-switcher",
            WINDOW_SWITCHER_WIDTH,
        );
        window.update_property(&[Property::Label("Kestrel window switcher")]);
        let root = surface_root(&window);
        let status = status_label(gate.unwrap_or(&model.status));
        status.update_property(&[Property::Label("Window switcher status")]);
        status.set_focusable(true);
        root.prepend(&status);
        let (results, scroll) = results_list(&root);
        results.update_property(&[Property::Label("Window switcher windows")]);
        let switcher_handles = Rc::new(RefCell::new(Vec::new()));

        let sender = commands.clone();
        let handles = Rc::clone(&switcher_handles);
        results.connect_row_activated(move |_, row| {
            let Ok(index) = usize::try_from(row.index()) else {
                return;
            };
            let Some(handle) = handles.borrow().get(index).copied() else {
                return;
            };
            let _ = sender.try_send(ApplicationCommand::WindowSwitcher(
                WindowSwitcherCommand::Commit {
                    handle: Some(handle),
                },
            ));
        });

        let gated = gate.is_some();
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let key_sender = commands.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            if key == gdk::Key::Escape {
                let _ = key_sender.try_send(ApplicationCommand::WindowSwitcher(
                    WindowSwitcherCommand::Cancel,
                ));
                return glib::Propagation::Stop;
            }
            if gated {
                if matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab) {
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            let command = match key {
                gdk::Key::Tab if shift => WindowSwitcherCommand::Move(SwitcherDirection::Backward),
                gdk::Key::Tab => WindowSwitcherCommand::Move(SwitcherDirection::Forward),
                gdk::Key::ISO_Left_Tab => WindowSwitcherCommand::Move(SwitcherDirection::Backward),
                gdk::Key::Down => WindowSwitcherCommand::Move(SwitcherDirection::Forward),
                gdk::Key::Up => WindowSwitcherCommand::Move(SwitcherDirection::Backward),
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    WindowSwitcherCommand::Commit { handle: None }
                }
                _ => return glib::Propagation::Proceed,
            };
            let _ = key_sender.try_send(ApplicationCommand::WindowSwitcher(command));
            glib::Propagation::Stop
        });
        window.add_controller(keys);

        let surface = Self {
            kind: FocusTarget::WindowSwitcher,
            window,
            status,
            results,
            scroll,
            result_ids: Rc::new(RefCell::new(Vec::new())),
            result_destructive: Rc::new(RefCell::new(Vec::new())),
            switcher_handles,
            switcher_announced: RefCell::new(None),
            switcher_scroll_generation: Rc::new(Cell::new(0)),
            switcher_scroll_animation: Rc::new(RefCell::new(None)),
            bar: None,
            query: RefCell::new(String::new()),
            unavailable: gate.map(str::to_owned),
        };
        surface.window.set_child(Some(&root));
        surface.set_window_switcher(model, gate);
        present(&surface.window, startup_id);
        surface
    }

    /// Replaces the switcher rows and selection from a fresh snapshot.
    pub fn set_window_switcher(&self, model: &WindowSwitcherViewModel, gate: Option<&str>) {
        if self.kind != FocusTarget::WindowSwitcher {
            return;
        }
        // Any pending scroll belongs to the previous selection.
        if let Some(animation) = self.switcher_scroll_animation.borrow_mut().take() {
            animation.pause();
        }
        let generation = self.switcher_scroll_generation.get().wrapping_add(1);
        self.switcher_scroll_generation.set(generation);
        if let Some(gate) = gate.or(self.unavailable.as_deref()) {
            self.status.set_text(gate);
            self.results.set_visible(false);
            if self.window.is_active() {
                self.status.grab_focus();
            } else {
                GtkWindowExt::set_focus(&self.window, Some(&self.status));
            }
            self.announce_switcher_status(gate);
            return;
        }
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let mut handles = self.switcher_handles.borrow_mut();
        handles.clear();
        let mut selected_row = None;
        for entry in &model.entries {
            let row = switcher_row(entry);
            self.results.append(&row);
            handles.push(entry.handle);
            if entry.selected {
                selected_row = Some(row);
            }
        }
        drop(handles);
        self.status.set_text(&model.status);
        self.results.set_visible(!model.entries.is_empty());
        let reduced_motion = model.reduce_motion
            || gtk::Settings::default()
                .is_some_and(|settings| !settings.is_gtk_enable_animations());
        self.scroll.set_kinetic_scrolling(!reduced_motion);
        if reduced_motion {
            self.window.add_css_class("reduced-motion");
        } else {
            self.window.remove_css_class("reduced-motion");
        }
        if let Some(row) = selected_row {
            self.results.select_row(Some(&row));
            if self.window.is_active() {
                row.grab_focus();
            } else {
                GtkWindowExt::set_focus(&self.window, Some(&row));
            }
            self.scroll_switcher_row_into_view(&row, reduced_motion, generation);
        } else if self.window.is_active() {
            self.status.grab_focus();
        } else {
            GtkWindowExt::set_focus(&self.window, Some(&self.status));
        }
        self.announce_switcher(model);
    }

    fn announce_switcher_status(&self, status: &str) {
        let previous = self.switcher_announced.replace(Some(SwitcherAnnounced {
            selected: None,
            entries: 0,
            status: status.to_owned(),
        }));
        if previous
            .as_ref()
            .is_some_and(|previous| previous.status == status)
        {
            return;
        }
        self.window
            .announce(status, AccessibleAnnouncementPriority::Medium);
    }

    fn announce_switcher(&self, model: &WindowSwitcherViewModel) {
        let previous = self.switcher_announced.replace(Some(SwitcherAnnounced {
            selected: model.selected,
            entries: model.entries.len(),
            status: model.status.clone(),
        }));
        let mut messages = Vec::new();
        if let Some(entry) = model.entries.iter().find(|entry| entry.selected) {
            if previous.as_ref().and_then(|previous| previous.selected) != Some(entry.handle) {
                messages.push(entry.accessible_label.clone());
            } else if previous
                .as_ref()
                .is_some_and(|previous| previous.entries != model.entries.len())
            {
                messages.push(format!("{} windows", model.entries.len()));
            }
        } else if model.entries.is_empty()
            && previous
                .as_ref()
                .is_none_or(|previous| previous.entries != 0 || previous.status != model.status)
        {
            messages.push(model.status.clone());
        }
        let status_changed = match &previous {
            Some(previous) => previous.status != model.status && !model.status.is_empty(),
            None => !model.can_activate && !model.entries.is_empty(),
        };
        if status_changed && !messages.iter().any(|message| message == &model.status) {
            messages.push(model.status.clone());
        }
        for message in messages {
            self.window
                .announce(&message, AccessibleAnnouncementPriority::Medium);
        }
    }

    fn scroll_switcher_row_into_view(
        &self,
        row: &adw::ActionRow,
        reduced_motion: bool,
        generation: u64,
    ) {
        let scroll = self.scroll.downgrade();
        let results = self.results.downgrade();
        let row = row.downgrade();
        let generation_cell = Rc::clone(&self.switcher_scroll_generation);
        let animation_slot = Rc::clone(&self.switcher_scroll_animation);
        glib::idle_add_local_once(move || {
            if generation_cell.get() != generation {
                return;
            }
            let (Some(scroll), Some(results), Some(row)) =
                (scroll.upgrade(), results.upgrade(), row.upgrade())
            else {
                return;
            };
            let Some(bounds) = row.compute_bounds(&results) else {
                return;
            };
            let adjustment = scroll.vadjustment();
            if adjustment.page_size() <= 0.0 {
                return;
            }
            let target = scroll_target_offset(
                f64::from(bounds.y()),
                f64::from(bounds.y() + bounds.height()),
                adjustment.page_size(),
                adjustment.value(),
                adjustment.upper(),
            );
            if (target - adjustment.value()).abs() < 0.5 {
                return;
            }
            if reduced_motion {
                if let Some(animation) = animation_slot.borrow_mut().take() {
                    animation.pause();
                }
                adjustment.set_value(target);
                return;
            }
            let animation = adw::TimedAnimation::new(
                &scroll,
                adjustment.value(),
                target,
                150,
                adw::PropertyAnimationTarget::new(&adjustment, "value"),
            );
            animation.set_easing(adw::Easing::EaseOutCubic);
            animation.play();
            animation_slot.replace(Some(animation));
        });
    }

    /// Replaces the command-bar results; the first result is preselected.
    pub fn set_command_bar(&self, model: &CommandBarViewModel) {
        if self.kind != FocusTarget::CommandBar || self.unavailable.is_some() {
            return;
        }
        let query_changed = {
            let mut last = self.query.borrow_mut();
            let changed = *last != model.query;
            if changed {
                *last = model.query.clone();
            }
            changed
        };
        if query_changed {
            if let Some(bar) = &self.bar {
                bar.query_changed();
            }
        }
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let mut ids = self.result_ids.borrow_mut();
        let mut destructive = self.result_destructive.borrow_mut();
        ids.clear();
        destructive.clear();
        for result in &model.results {
            let row = plain_row()
                .title(format!("{} · {}", result.source, result.title))
                .subtitle(&result.detail)
                .build();
            row.set_activatable(model.running);
            if let Some(rgb) = result.swatch {
                row.add_prefix(&color_swatch(rgb));
            }
            row.update_property(&[Property::Label(&format!(
                "{} result {}",
                result.source, result.title
            ))]);
            self.results.append(&row);
            ids.push(result.id.clone());
            destructive.push(result.destructive.clone());
        }
        let visible = !ids.is_empty();
        drop(destructive);
        drop(ids);
        let confirming = self.bar.as_ref().is_some_and(|bar| bar.prompt_open());
        self.results.set_visible(visible && !confirming);
        if query_changed {
            self.status
                .set_text(if !visible && !model.query.trim().is_empty() {
                    "No command results"
                } else {
                    COMMAND_BAR_HINT
                });
        }
        if let Some(first) = self.results.row_at_index(0) {
            self.results.select_row(Some(&first));
        }
    }

    /// Whether this floating surface is displaying an unavailability gate.
    pub fn is_gated(&self) -> bool {
        self.unavailable.is_some()
    }

    /// Shows the outcome of the last run, success or typed error.
    pub fn show_outcome(&self, message: &str) {
        self.status.set_text(message);
    }
}

fn surface_window(
    application: &adw::Application,
    parent: Option<&gtk::Window>,
    title: &str,
    namespace: &str,
    width: i32,
) -> gtk::Window {
    let window = gtk::Window::builder()
        .application(application)
        .title(title)
        .decorated(false)
        .resizable(false)
        .default_width(width)
        .build();
    window.add_css_class("background");
    if let SurfacePlacement::LayerShell { .. } = layer_shell::observed_placement() {
        layer_shell::configure_window(&window, namespace);
    } else if let Some(parent) = parent.filter(|parent| parent.is_mapped()) {
        window.set_transient_for(Some(parent));
    }

    // Activating another window dismisses the surface.
    window.connect_is_active_notify(|window| {
        if window.is_active() {
            return;
        }
        let weak_window = window.downgrade();
        glib::timeout_add_local_once(DISMISS_DELAY, move || {
            if let Some(window) = weak_window.upgrade() {
                if !window.is_active() && window.is_visible() {
                    window.close();
                }
            }
        });
    });
    window
}

fn surface_root(window: &gtk::Window) -> gtk::Box {
    let root = gtk::Box::new(Orientation::Vertical, 8);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(12);
    root.set_margin_end(12);
    root.set_width_request(window.default_width() - 24);
    root
}

fn status_label(text: &str) -> gtk::Label {
    let status = gtk::Label::new(Some(text));
    status.set_wrap(true);
    status.set_xalign(0.0);
    status.add_css_class("dim-label");
    status.update_property(&[Property::Label("Status")]);
    status
}

/// One switcher row with its accessible label, list position, and a visible
/// non-color selection cue that stays aligned whether selected or not.
fn switcher_row(entry: &kestrel::WindowSwitcherEntryViewModel) -> adw::ActionRow {
    let row = plain_row()
        .title(&entry.app_label)
        .subtitle(&entry.detail)
        .subtitle_lines(1)
        .build();
    row.set_title_lines(1);
    row.set_hexpand(true);
    row.set_activatable(true);
    // AdwActionRow points LabelledBy/DescribedBy at its own title and
    // subtitle labels, which shadows Property::Label on the row. Clear those
    // relations so screen readers use the full accessible label (app, title,
    // state, selection, and position) and keep only the list position.
    let no_relations: &[&gtk::Accessible] = &[];
    row.update_relation(&[
        Relation::LabelledBy(no_relations),
        Relation::DescribedBy(no_relations),
        Relation::PosInSet(entry.position as i32),
        Relation::SetSize(entry.total as i32),
    ]);
    row.update_property(&[Property::Label(&entry.accessible_label)]);
    if entry.selected {
        let indicator = gtk::Image::from_icon_name("pan-end-symbolic");
        indicator.set_pixel_size(16);
        indicator.set_valign(gtk::Align::Center);
        indicator.update_property(&[Property::Label("Selected")]);
        row.add_prefix(&indicator);
        row.add_css_class("kestrel-switcher-selected");
    } else {
        let spacer = gtk::Box::new(Orientation::Horizontal, 0);
        spacer.set_valign(gtk::Align::Center);
        spacer.set_size_request(16, -1);
        row.add_prefix(&spacer);
    }
    row
}

/// Computes the vertical scroll offset that brings the selected row into view
/// without overshooting the top or bottom of the scrollable content.
fn scroll_target_offset(
    selected_top: f64,
    selected_bottom: f64,
    viewport_height: f64,
    current_offset: f64,
    content_height: f64,
) -> f64 {
    let max_offset = (content_height - viewport_height).max(0.0);
    let current = current_offset.clamp(0.0, max_offset);
    let target = if selected_bottom > current + viewport_height {
        selected_bottom - viewport_height
    } else if selected_top < current {
        selected_top
    } else {
        current
    };
    target.clamp(0.0, max_offset)
}

fn results_list(root: &gtk::Box) -> (gtk::ListBox, gtk::ScrolledWindow) {
    let results = gtk::ListBox::new();
    results.set_selection_mode(gtk::SelectionMode::Single);
    results.add_css_class("boxed-list");
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(MAX_RESULTS_HEIGHT)
        .child(&results)
        .build();
    root.append(&scroll);
    (results, scroll)
}

/// Closes the surface on Escape; the bar's own controller handles the key
/// while a confirmation is open.
fn add_escape_close(window: &gtk::Window) {
    let escape = gtk::EventControllerKey::new();
    escape.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak_window = window.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key != gdk::Key::Escape {
            return glib::Propagation::Proceed;
        }
        if let Some(window) = weak_window.upgrade() {
            window.close();
        }
        glib::Propagation::Stop
    });
    window.add_controller(escape);
}

struct ConfirmationPanel {
    panel: gtk::Box,
    action: gtk::Label,
    effect: gtk::Label,
    confirm: gtk::Button,
    cancel: gtk::Button,
}

/// The in-bar confirmation: names the action and describes its effect.
fn confirmation_panel() -> ConfirmationPanel {
    let panel = gtk::Box::new(Orientation::Vertical, 0);
    panel.add_css_class("card");
    panel.set_visible(false);
    panel.update_property(&[Property::Label("Command confirmation")]);

    let inner = gtk::Box::new(Orientation::Vertical, 8);
    inner.set_margin_top(12);
    inner.set_margin_bottom(12);
    inner.set_margin_start(12);
    inner.set_margin_end(12);

    let action = gtk::Label::new(None);
    action.set_xalign(0.0);
    action.set_wrap(true);
    action.add_css_class("heading");
    let effect = gtk::Label::new(None);
    effect.set_xalign(0.0);
    effect.set_wrap(true);

    let buttons = gtk::Box::new(Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let confirm = gtk::Button::with_label("Confirm");
    confirm.add_css_class("destructive-action");
    cancel.update_property(&[Property::Label("Cancel")]);
    confirm.update_property(&[Property::Label("Confirm")]);
    buttons.append(&cancel);
    buttons.append(&confirm);
    inner.append(&action);
    inner.append(&effect);
    inner.append(&buttons);
    panel.append(&inner);

    ConfirmationPanel {
        panel,
        action,
        effect,
        confirm,
        cancel,
    }
}

/// The command bar's confirmation controls, sharing the result rows and the
/// sender the bar uses to run results.
struct BarUi {
    machine: RefCell<ConfirmationState>,
    window: glib::WeakRef<gtk::Window>,
    query: gtk::SearchEntry,
    panel: gtk::Box,
    action: gtk::Label,
    effect: gtk::Label,
    confirm: gtk::Button,
    cancel: gtk::Button,
    status: gtk::Label,
    status_before_prompt: RefCell<Option<String>>,
    results: gtk::ListBox,
    ids: Rc<RefCell<Vec<String>>>,
    destructive: Rc<RefCell<Vec<Option<DestructiveAction>>>>,
    commands: Sender<ApplicationCommand>,
}

impl BarUi {
    fn prompt_open(&self) -> bool {
        self.machine.borrow().is_confirming()
    }

    fn apply(&self, outcome: ConfirmationOutcome) {
        match outcome {
            ConfirmationOutcome::Ask { destructive, .. } => self.show_prompt(&destructive),
            ConfirmationOutcome::Run(id) => {
                self.hide_prompt();
                let _ = self
                    .commands
                    .try_send(ApplicationCommand::CommandBar(CommandBarCommand::Run(id)));
            }
            ConfirmationOutcome::Cancelled => self.hide_prompt(),
            ConfirmationOutcome::Ignored | ConfirmationOutcome::PassThrough => {}
        }
    }

    fn show_prompt(&self, destructive: &DestructiveAction) {
        self.status_before_prompt
            .borrow_mut()
            .get_or_insert_with(|| self.status.text().to_string());
        self.action.set_text(&destructive.action);
        self.effect.set_text(&destructive.effect);
        let confirm_label = format!("Confirm {}", destructive.action);
        self.panel
            .update_property(&[Property::Label(&confirm_label)]);
        self.confirm.update_property(&[
            Property::Label(&confirm_label),
            Property::Description(&destructive.effect),
        ]);
        self.cancel
            .update_property(&[Property::Label(&format!("Cancel {}", destructive.action))]);
        self.confirm
            .set_tooltip_text(Some(&format!("{confirm_label}: {}", destructive.effect)));
        self.cancel
            .set_tooltip_text(Some(&format!("Cancel {}", destructive.action)));
        self.status.set_text(CONFIRMATION_HINT);
        self.results.set_visible(false);
        self.panel.set_visible(true);
    }

    fn hide_prompt(&self) {
        if !self.panel.is_visible() {
            return;
        }
        self.panel.set_visible(false);
        self.results.set_visible(!self.ids.borrow().is_empty());
        if let Some(previous) = self.status_before_prompt.borrow_mut().take() {
            self.status.set_text(&previous);
        }
        if let Some(window) = self.window.upgrade().filter(|window| window.is_active()) {
            GtkWindowExt::set_focus(&window, Some(&self.query));
        }
    }

    fn query_changed(&self) {
        let outcome = self
            .machine
            .borrow_mut()
            .feed(ConfirmationInput::QueryChanged);
        self.apply(outcome);
    }

    fn focus_lost(&self) {
        let outcome = self.machine.borrow_mut().feed(ConfirmationInput::FocusLost);
        self.apply(outcome);
    }

    fn closed(&self) {
        let outcome = self.machine.borrow_mut().feed(ConfirmationInput::Closed);
        self.apply(outcome);
    }

    /// Cancels an open confirmation and reports whether the key was handled.
    fn escape(&self) -> bool {
        let outcome = self.machine.borrow_mut().feed(ConfirmationInput::Escape);
        let handled = matches!(outcome, ConfirmationOutcome::Cancelled);
        self.apply(outcome);
        handled
    }

    fn confirm_clicked(&self) {
        let outcome = self
            .machine
            .borrow_mut()
            .feed(ConfirmationInput::ConfirmClicked);
        self.apply(outcome);
    }

    fn cancel_clicked(&self) {
        let outcome = self
            .machine
            .borrow_mut()
            .feed(ConfirmationInput::CancelClicked);
        self.apply(outcome);
    }

    fn selected(&self) -> Option<(String, Option<DestructiveAction>)> {
        let row = self.results.selected_row()?;
        let index = usize::try_from(row.index()).ok()?;
        let id = self.ids.borrow().get(index).cloned()?;
        let destructive = self.destructive.borrow().get(index).cloned().flatten();
        Some((id, destructive))
    }

    fn selected_is_destructive(&self, index: i32) -> bool {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.destructive.borrow().get(index).cloned())
            .flatten()
            .is_some()
    }

    fn activate_index(&self, index: i32) {
        let Some(id) = usize::try_from(index)
            .ok()
            .and_then(|index| self.ids.borrow().get(index).cloned())
        else {
            return;
        };
        let destructive = usize::try_from(index)
            .ok()
            .and_then(|index| self.destructive.borrow().get(index).cloned())
            .flatten();
        let outcome = self
            .machine
            .borrow_mut()
            .feed(ConfirmationInput::Activated {
                id: &id,
                destructive: destructive.as_ref(),
            });
        self.apply(outcome);
    }

    fn key_pressed(&self, key: ConfirmKey) {
        let outcome = if self.prompt_open() {
            self.machine
                .borrow_mut()
                .feed(ConfirmationInput::KeyPressed {
                    key,
                    id: None,
                    destructive: None,
                })
        } else {
            let selected = self.selected();
            let (id, destructive) = match &selected {
                Some((id, destructive)) => (Some(id.as_str()), destructive.as_ref()),
                None => (None, None),
            };
            self.machine
                .borrow_mut()
                .feed(ConfirmationInput::KeyPressed {
                    key,
                    id,
                    destructive,
                })
        };
        self.apply(outcome);
    }

    fn key_released(&self, key: ConfirmKey) {
        let outcome = self
            .machine
            .borrow_mut()
            .feed(ConfirmationInput::KeyReleased(key));
        self.apply(outcome);
    }
}

/// Moves the highlight; focus stays in the search field so typing continues.
fn move_selection(results: &gtk::ListBox, delta: i32) {
    let mut index = results.selected_row().map_or(-1, |row| row.index()) + delta;
    while index >= 0 {
        let Some(row) = results.row_at_index(index) else {
            return;
        };
        if row.is_sensitive() {
            results.select_row(Some(&row));
            return;
        }
        index += delta;
    }
}

fn first_sensitive_row(results: &gtk::ListBox) -> Option<gtk::ListBoxRow> {
    (0..)
        .map_while(|index| results.row_at_index(index))
        .find(|row| row.is_sensitive())
}

/// Shift+Return pastes a clipboard result and runs anything else as Return does.
fn run_result_paste(commands: &Sender<ApplicationCommand>, ids: &RefCell<Vec<String>>, index: i32) {
    let id = usize::try_from(index)
        .ok()
        .and_then(|index| ids.borrow().get(index).cloned());
    if let Some(id) = id {
        if let Some(item_id) = id
            .strip_prefix("clipboard:")
            .and_then(|item_id| item_id.parse::<u64>().ok())
        {
            let _ = commands.try_send(ApplicationCommand::Clipboard(
                kestrel::ClipboardCommand::Paste {
                    item_id,
                    plain_text: false,
                },
            ));
            return;
        }
        let _ = commands.try_send(ApplicationCommand::CommandBar(CommandBarCommand::Run(id)));
    }
}

fn present(window: &gtk::Window, startup_id: Option<&str>) {
    if let Some(startup_id) = startup_id {
        window.set_startup_id(startup_id);
    }
    window.present();
}

#[cfg(test)]
mod tests {
    use super::scroll_target_offset;

    #[test]
    fn scroll_target_keeps_the_selected_row_visible_on_forward_backward_and_wrap_moves() {
        const VIEWPORT: f64 = 120.0;
        const CONTENT: f64 = 400.0;
        const MAX: f64 = CONTENT - VIEWPORT;

        // Already visible at the top; moving within the viewport changes nothing.
        assert_eq!(scroll_target_offset(0.0, 40.0, VIEWPORT, 0.0, CONTENT), 0.0);
        assert_eq!(
            scroll_target_offset(80.0, 120.0, VIEWPORT, 40.0, CONTENT),
            40.0
        );
        // Forward past the bottom edge scrolls just enough.
        assert_eq!(
            scroll_target_offset(100.0, 140.0, VIEWPORT, 0.0, CONTENT),
            20.0
        );
        assert_eq!(
            scroll_target_offset(200.0, 240.0, VIEWPORT, 0.0, CONTENT),
            120.0
        );
        // Backward above the top edge scrolls up just enough.
        assert_eq!(
            scroll_target_offset(40.0, 80.0, VIEWPORT, 200.0, CONTENT),
            40.0
        );
        // The last row stops at the bottom bound without overshooting.
        assert_eq!(
            scroll_target_offset(360.0, 400.0, VIEWPORT, 0.0, CONTENT),
            MAX
        );
        // Wrapping from the last row to the first scrolls back to the top.
        assert_eq!(scroll_target_offset(0.0, 40.0, VIEWPORT, MAX, CONTENT), 0.0);
        // Wrapping from the first row to the last scrolls to the bottom bound.
        assert_eq!(
            scroll_target_offset(360.0, 400.0, VIEWPORT, 0.0, CONTENT),
            MAX
        );
        // Content shorter than the viewport never scrolls.
        assert_eq!(scroll_target_offset(0.0, 40.0, 200.0, 10.0, 100.0), 0.0);
    }
}
