//! Snippet library panel and editor.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use super::widgets::{
    SearchGuard, connect_line_movement, plain_row, stacked_row, stacked_row_error, turn_on_row,
};
use adw::prelude::*;
use async_channel::Sender;
use gtk::{Orientation, PolicyType, accessible::Property};
use kestrel::{ApplicationCommand, SnippetDraftError, SnippetDraftViewModel, SnippetsCommand};

pub(super) struct SnippetPanel {
    pub(super) container: gtk::Box,
    pub(super) status: gtk::Label,
    pub(super) insertion: gtk::Label,
    pub(super) results: gtk::Box,
    editor: EditorHandle,
}

/// The draft last rendered into the editor, so an update with the same draft
/// leaves the text the user typed alone.
type EditorSignature = (SnippetDraftViewModel, Option<SnippetDraftError>, bool);

/// The editor's open state and its widgets, cloned into button handlers so a
/// click opens or closes the editor before the controller's update arrives.
#[derive(Clone)]
struct EditorHandle {
    container: gtk::Box,
    draft_label: gtk::Label,
    new_button: gtk::Button,
    is_open: Rc<Cell<bool>>,
    loaded: Rc<RefCell<Option<EditorSignature>>>,
    focus_pending: Rc<Cell<bool>>,
}

impl EditorHandle {
    fn open(&self, label: &str) {
        self.is_open.set(true);
        self.loaded.borrow_mut().take();
        self.focus_pending.set(true);
        while let Some(child) = self.container.first_child() {
            child.unparent();
        }
        self.container.set_visible(true);
        self.draft_label.set_text(label);
        self.new_button.set_visible(false);
    }

    fn close(&self) {
        self.is_open.set(false);
        self.loaded.borrow_mut().take();
        self.focus_pending.set(false);
        while let Some(child) = self.container.first_child() {
            child.unparent();
        }
        self.container.set_visible(false);
        self.draft_label.set_text("");
        self.new_button.set_visible(true);
    }
}

pub(super) fn build_snippet_panel(
    snippets: &kestrel::SnippetsViewModel,
    commands: &Sender<ApplicationCommand>,
    previous: Option<SnippetPanel>,
) -> SnippetPanel {
    let container = gtk::Box::new(Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .title("Snippets")
        .description(
            "Reusable text with local date, time, time zone, and clipboard variables. \
             Insertion is only offered when a provider is verified.",
        )
        .build();
    if let Some(turn_on) = &snippets.turn_on {
        group.add(&turn_on_row(turn_on, commands));
    }

    let status = gtk::Label::new(Some(&snippets.status));
    status.set_wrap(true);
    status.set_xalign(0.0);
    status.add_css_class("dim-label");
    let new_button = gtk::Button::with_label("New snippet");
    new_button.add_css_class("suggested-action");
    new_button.set_valign(gtk::Align::Center);
    new_button.set_sensitive(snippets.running);
    new_button.update_property(&[
        Property::Label("New snippet"),
        Property::Description("Open an empty snippet editor"),
    ]);
    let status_row = adw::ActionRow::new();
    status_row.set_title("Library");
    status_row.add_suffix(&status);
    status_row.add_suffix(&new_button);
    group.add(&status_row);

    let insertion = gtk::Label::new(Some(&snippets.insertion_status));
    insertion.set_wrap(true);
    insertion.set_xalign(0.0);
    insertion.add_css_class("dim-label");
    let insertion_row = plain_row()
        .title("Insertion")
        .subtitle("Insertion only happens when you ask for it.")
        .subtitle_lines(0)
        .build();
    insertion_row.add_suffix(&insertion);
    group.add(&insertion_row);

    if let Some(directory) = &snippets.directory {
        let row = plain_row()
            .title("Storage")
            .subtitle(format!("Private file directory: {directory}"))
            .subtitle_lines(0)
            .sensitive(false)
            .build();
        row.update_property(&[Property::Label("Snippet storage directory")]);
        group.add(&row);
    }
    for warning in &snippets.warnings {
        let row = plain_row()
            .title(&warning.feature_id)
            .subtitle(&warning.message)
            .subtitle_lines(0)
            .sensitive(false)
            .build();
        row.update_property(&[Property::Label(&format!(
            "{}: {}",
            warning.feature_id, warning.message
        ))]);
        group.add(&row);
    }

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search snippets")
        .hexpand(true)
        .build();
    search.update_property(&[
        Property::Label("Search snippets"),
        Property::Description("Searches names, folders, triggers, and snippet text"),
    ]);
    let search_row = adw::ActionRow::new();
    search_row.set_title("Search");
    search_row.add_suffix(&search);
    search_row.set_activatable_widget(Some(&search));
    let guard: SearchGuard = std::rc::Rc::new(std::cell::Cell::new(false));
    let handler_guard = std::rc::Rc::clone(&guard);
    let sender = commands.clone();
    search.connect_search_changed(move |entry| {
        if handler_guard.get() {
            return;
        }
        let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Search(
            entry.text().to_string(),
        )));
    });
    if !snippets.search_query.is_empty() {
        guard.set(true);
        search.set_text(&snippets.search_query);
        guard.set(false);
    }
    group.add(&search_row);

    // Keep the editor's widgets and typed text when the page is rebuilt, so a
    // full render neither loses an open draft nor reopens a closed editor.
    let editor = match previous.map(|panel| panel.editor) {
        Some(editor) => {
            editor.container.unparent();
            EditorHandle {
                container: editor.container,
                draft_label: editor.draft_label,
                new_button: new_button.clone(),
                is_open: editor.is_open,
                loaded: editor.loaded,
                focus_pending: editor.focus_pending,
            }
        }
        None => {
            let container = gtk::Box::new(Orientation::Vertical, 6);
            let draft_label = gtk::Label::new(None);
            draft_label.set_wrap(true);
            draft_label.set_xalign(0.0);
            draft_label.add_css_class("dim-label");
            EditorHandle {
                container,
                draft_label,
                new_button: new_button.clone(),
                is_open: Rc::new(Cell::new(snippets.draft.is_some())),
                loaded: Rc::new(RefCell::new(None)),
                focus_pending: Rc::new(Cell::new(false)),
            }
        }
    };
    // Retain widgets across updates.
    let results = gtk::Box::new(Orientation::Vertical, 6);

    if snippets.running
        && snippets.search_query.is_empty()
        && snippets.items.is_empty()
        && snippets.total > 0
    {
        let _ = commands.try_send(ApplicationCommand::Snippets(SnippetsCommand::Search(
            String::new(),
        )));
    }
    let panel = SnippetPanel {
        container: container.clone(),
        status,
        insertion,
        results: results.clone(),
        editor,
    };

    let opener = panel.editor.clone();
    let sender = commands.clone();
    new_button.connect_clicked(move |_| {
        opener.open("New snippet");
        let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::New));
    });

    group.add(&panel.editor.container);
    fill_snippet_panel(&panel, snippets, commands);
    group.add(&results);
    container.append(&group);
    panel
}

pub(super) fn fill_snippet_panel(
    panel: &SnippetPanel,
    snippets: &kestrel::SnippetsViewModel,
    commands: &Sender<ApplicationCommand>,
) {
    match &snippets.draft {
        None => {
            // A fresh panel has nothing to close, and a click that has not
            // received its draft yet keeps the editor it just opened.
            if panel.editor.loaded.borrow().is_some() {
                panel.editor.close();
            } else {
                panel
                    .editor
                    .container
                    .set_visible(panel.editor.is_open.get());
            }
        }
        Some(draft) => {
            if !panel.editor.is_open.get() {
                // A cancelled edit can still be met by an earlier update;
                // only New snippet and Edit reopen the editor.
                panel.editor.container.set_visible(false);
            } else {
                let signature = (
                    draft.clone(),
                    snippets.draft_error.clone(),
                    snippets.running,
                );
                if panel.editor.loaded.borrow().as_ref() != Some(&signature) {
                    fill_editor(panel, draft, snippets, commands);
                    *panel.editor.loaded.borrow_mut() = Some(signature);
                }
                panel.editor.container.set_visible(true);
            }
        }
    }
    panel
        .editor
        .new_button
        .set_visible(!panel.editor.is_open.get());

    if snippets.items.is_empty() {
        let searching = !snippets.search_query.trim().is_empty();
        let title = if searching {
            "No snippets match the search"
        } else {
            "No snippets yet"
        };
        let description = if searching {
            "Clear the search to see every saved snippet."
        } else if snippets.running {
            "Choose New snippet to add the first one."
        } else {
            ""
        };
        let mut row = plain_row().title(title).sensitive(false);
        if !description.is_empty() {
            row = row.subtitle(description).subtitle_lines(0);
        }
        let row = row.build();
        row.update_property(&[Property::Label(title), Property::Description(description)]);
        panel.results.append(&row);
        return;
    }

    for item in &snippets.items {
        let row = plain_row()
            .title(if let Some(folder) = &item.folder {
                format!("{} · {}", item.name, folder)
            } else {
                item.name.clone()
            })
            .subtitle(&item.preview)
            .subtitle_lines(2)
            .build();
        row.update_property(&[Property::Label(&format!("{}: {}", item.name, item.preview))]);

        let controls = gtk::Box::new(Orientation::Horizontal, 6);
        let insert = gtk::Button::with_label("Insert");
        let can_insert = snippets.running && snippets.insertion_available;
        insert.set_sensitive(can_insert);
        insert.update_property(&[Property::Label(&format!("Insert {}", item.name))]);
        insert.set_tooltip_text(Some(if can_insert {
            "Render the variables and type this snippet into the focused window"
        } else if !snippets.running {
            snippets.status.as_str()
        } else {
            "Insertion needs a verified provider"
        }));
        let sender = commands.clone();
        let name = item.name.clone();
        insert.connect_clicked(move |_| {
            let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Insert(
                name.clone(),
            )));
        });
        controls.append(&insert);

        let edit = gtk::Button::with_label("Edit");
        edit.update_property(&[Property::Label(&format!("Edit {}", item.name))]);
        let editor = panel.editor.clone();
        let sender = commands.clone();
        let name = item.name.clone();
        edit.connect_clicked(move |_| {
            editor.open("Editing a stored snippet");
            let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Edit(
                name.clone(),
            )));
        });
        controls.append(&edit);

        let delete = gtk::Button::with_label("Delete");
        delete.set_sensitive(snippets.running);
        delete.update_property(&[Property::Label(&format!("Delete {}", item.name))]);
        let sender = commands.clone();
        let name = item.name.clone();
        delete.connect_clicked(move |_| {
            let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Delete(
                name.clone(),
            )));
        });
        controls.append(&delete);
        row.add_suffix(&controls);
        panel.results.append(&row);
    }
}

fn fill_editor(
    panel: &SnippetPanel,
    draft: &SnippetDraftViewModel,
    snippets: &kestrel::SnippetsViewModel,
    commands: &Sender<ApplicationCommand>,
) {
    if panel.editor.draft_label.parent().is_some() {
        panel.editor.draft_label.unparent();
    }
    while let Some(child) = panel.editor.container.first_child() {
        child.unparent();
    }
    panel.editor.draft_label.set_text(if draft.is_new {
        "New snippet"
    } else {
        "Editing a stored snippet"
    });
    let draft_row = plain_row()
        .title("Editor")
        .subtitle("Name, optional folder, optional trigger, and the snippet text.")
        .subtitle_lines(0)
        .build();
    draft_row.add_suffix(&panel.editor.draft_label);
    panel.editor.container.append(&draft_row);

    let editable = snippets.running;
    let draft_error = snippets.draft_error.as_ref();
    let error_for = |field| {
        draft_error
            .filter(|error| error.field == field)
            .map(|error| error.message.as_str())
    };
    let name = entry_row(
        panel,
        "Name",
        "Shown in the list and the command bar; must be unique.",
        &draft.name,
        editable,
        error_for(kestrel::SnippetDraftField::Name),
    );
    let folder = entry_row(
        panel,
        "Folder",
        "Optional group, such as Work or Email.",
        &draft.folder,
        editable,
        error_for(kestrel::SnippetDraftField::Folder),
    );
    let trigger = entry_row(
        panel,
        "Trigger",
        "Optional code that starts with a symbol, like ;addr. Type it in the command bar to \
         insert this snippet.",
        &draft.trigger,
        editable,
        error_for(kestrel::SnippetDraftField::Trigger),
    );
    let content = text_view_row(
        panel,
        &draft.content,
        editable,
        error_for(kestrel::SnippetDraftField::Content),
    );

    let actions = gtk::Box::new(Orientation::Horizontal, 6);
    let cancel = gtk::Button::with_label("Cancel");
    cancel.update_property(&[Property::Label("Cancel snippet edit")]);
    cancel.set_tooltip_text(Some("Close the editor without saving"));
    let editor = panel.editor.clone();
    let sender = commands.clone();
    cancel.connect_clicked(move |_| {
        editor.close();
        let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Cancel));
    });
    let save = gtk::Button::with_label("Save");
    save.set_sensitive(editable);
    save.update_property(&[Property::Label("Save snippet")]);
    save.set_tooltip_text(Some(
        "Validate and store the snippet in the private snippet file",
    ));
    let sender = commands.clone();
    let name_entry = name.clone();
    let folder_entry = folder.clone();
    let trigger_entry = trigger.clone();
    let content_view = content.clone();
    save.connect_clicked(move |_| {
        let buffer = content_view.buffer();
        let text = buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .to_string();
        let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Save {
            name: name_entry.text().to_string(),
            folder: folder_entry.text().to_string(),
            trigger: trigger_entry.text().to_string(),
            content: text,
        }));
    });
    actions.append(&cancel);
    actions.append(&save);
    let action_row = adw::ActionRow::new();
    action_row.set_title("Save");
    action_row.set_subtitle("An empty folder or trigger stores no value for that field.");
    action_row.add_suffix(&actions);
    panel.editor.container.append(&action_row);

    if panel.editor.focus_pending.replace(false) {
        reveal_and_focus(&panel.editor.container, &name);
    }
}

/// Brings the freshly opened editor into view and puts the cursor in its first
/// field once the new rows have a layout.
fn reveal_and_focus(editor: &gtk::Box, name: &gtk::Entry) {
    let editor = editor.clone();
    let name = name.clone();
    gtk::glib::timeout_add_local_once(Duration::from_millis(30), move || {
        name.grab_focus();
        let Some(scrolled) = editor
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return;
        };
        let Some(content) = scrolled.child().and_then(|viewport| viewport.first_child()) else {
            return;
        };
        let Some(top) = editor.compute_point(&content, &gtk::graphene::Point::new(0.0, 0.0)) else {
            return;
        };
        let adjustment = scrolled.vadjustment();
        let reachable = (adjustment.upper() - adjustment.page_size()).max(0.0);
        adjustment.set_value(f64::from(top.y()).clamp(0.0, reachable));
    });
}

fn entry_row(
    panel: &SnippetPanel,
    title: &str,
    hint: &str,
    value: &str,
    sensitive: bool,
    error: Option<&str>,
) -> gtk::Entry {
    let entry = gtk::Entry::builder()
        .text(value)
        .hexpand(true)
        .sensitive(sensitive)
        .build();
    let description = error.unwrap_or(hint);
    entry.update_property(&[
        Property::Label(&format!("Snippet {title}")),
        Property::Description(description),
    ]);
    if error.is_some() {
        entry.add_css_class("error");
    }
    let row = match error {
        Some(error) => stacked_row_error(title, error, &entry),
        None => stacked_row(title, hint, &entry),
    };
    panel.editor.container.append(&row);
    entry
}

fn text_view_row(
    panel: &SnippetPanel,
    value: &str,
    editable: bool,
    error: Option<&str>,
) -> gtk::TextView {
    let view = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .editable(editable)
        .build();
    view.buffer().set_text(value);
    connect_line_movement(&view);
    let description = error.unwrap_or("");
    view.update_property(&[
        Property::Label("Snippet content"),
        Property::Description(description),
    ]);
    if error.is_some() {
        view.add_css_class("error");
    }
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::Never)
        .vscrollbar_policy(PolicyType::Automatic)
        .min_content_height(96)
        .child(&view)
        .build();
    let row = match error {
        Some(error) => stacked_row_error("Content", error, &scroller),
        None => stacked_row("Content", "", &scroller),
    };
    panel.editor.container.append(&row);
    view
}
