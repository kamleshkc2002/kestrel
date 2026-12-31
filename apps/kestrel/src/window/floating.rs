//! Floating command bar and quick panel surfaces.
//!
//! Each surface is an undecorated window: a layer-shell overlay where the
//! compositor offers one, otherwise a normal window. Closing it destroys the
//! window, and the compositor or window manager refocuses the previous one.

use std::{cell::RefCell, rc::Rc};

use super::{command_bar::color_swatch, widgets::plain_row};
use adw::prelude::*;
use async_channel::Sender;
use gtk::{Orientation, accessible::Property, gdk, glib};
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
    /// Result IDs in row order; empty for the quick panel and gated bar.
    result_ids: Rc<RefCell<Vec<String>>>,
    /// Destructive requirements in the same row order as `result_ids`.
    result_destructive: Rc<RefCell<Vec<Option<DestructiveAction>>>>,
    /// Window handles in row order for the window switcher.
    switcher_handles: Rc<RefCell<Vec<WindowHandle>>>,
    /// Confirmations and key-repeat tracking for the command bar.
    bar: Option<Rc<BarUi>>,
    /// The query the status line describes, so ticks keep a run outcome.
    query: RefCell<String>,
    /// Why the command bar cannot search, shown in place of the hint.
    unavailable: Option<String>,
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
        let results = results_list(&root);
        let result_ids = Rc::new(RefCell::new(Vec::new()));
        let result_destructive = Rc::new(RefCell::new(Vec::new()));
        let mut surface = Self {
            kind: FocusTarget::CommandBar,
            window,
            status,
            results,
            result_ids,
            result_destructive,
            switcher_handles: Rc::new(RefCell::new(Vec::new())),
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
        let results = results_list(&root);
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
            result_ids: Rc::new(RefCell::new(Vec::new())),
            result_destructive: Rc::new(RefCell::new(Vec::new())),
            switcher_handles: Rc::new(RefCell::new(Vec::new())),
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
        root.prepend(&status);
        let results = results_list(&root);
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
            result_ids: Rc::new(RefCell::new(Vec::new())),
            result_destructive: Rc::new(RefCell::new(Vec::new())),
            switcher_handles,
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
        if let Some(gate) = gate.or(self.unavailable.as_deref()) {
            self.status.set_text(gate);
            self.results.set_visible(false);
            return;
        }
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let mut handles = self.switcher_handles.borrow_mut();
        handles.clear();
        let mut selected_row = None;
        for entry in &model.entries {
            let row = plain_row()
                .title(&entry.app_label)
                .subtitle(&entry.detail)
                .subtitle_lines(1)
                .build();
            row.set_activatable(true);
            row.update_property(&[Property::Label(&entry.accessible_label)]);
            self.results.append(&row);
            handles.push(entry.handle);
            if Some(entry.handle) == model.selected {
                selected_row = Some(row);
            }
        }
        drop(handles);
        self.status.set_text(&model.status);
        self.results.set_visible(!model.entries.is_empty());
        if let Some(row) = selected_row {
            self.results.select_row(Some(&row));
            if self.window.is_active() {
                row.grab_focus();
            } else {
                GtkWindowExt::set_focus(&self.window, Some(&row));
            }
        }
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

fn results_list(root: &gtk::Box) -> gtk::ListBox {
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
    results
}

fn present(window: &gtk::Window, startup_id: Option<&str>) {
    if let Some(startup_id) = startup_id {
        window.set_startup_id(startup_id);
    }
    window.present();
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
