//! Snippet library panel and editor.

use super::widgets::{
    SearchGuard, connect_line_movement, plain_row, stacked_row, stacked_row_error, turn_on_row,
};
use adw::prelude::*;
use async_channel::Sender;
use gtk::{Orientation, PolicyType, accessible::Property};
use kestrel::{ApplicationCommand, SnippetsCommand};

pub(super) struct SnippetPanel {
    pub(super) container: gtk::Box,
    pub(super) status: gtk::Label,
    pub(super) insertion: gtk::Label,
    draft_label: gtk::Label,
    pub(super) editor: gtk::Box,
    pub(super) results: gtk::Box,
}

pub(super) fn build_snippet_panel(
    snippets: &kestrel::SnippetsViewModel,
    commands: &Sender<ApplicationCommand>,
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
    let status_row = adw::ActionRow::new();
    status_row.set_title("Library");
    status_row.add_suffix(&status);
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

    let draft_label = gtk::Label::new(None);
    draft_label.set_wrap(true);
    draft_label.set_xalign(0.0);
    draft_label.add_css_class("dim-label");
    let draft_row = plain_row()
        .title("Editor")
        .subtitle("Name, optional folder, optional trigger, and the snippet text.")
        .subtitle_lines(0)
        .build();
    draft_row.add_suffix(&draft_label);
    group.add(&draft_row);

    let editor = gtk::Box::new(Orientation::Vertical, 6);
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
        draft_label,
        editor: editor.clone(),
        results: results.clone(),
    };
    group.add(&editor);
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
    let draft = snippets
        .draft
        .clone()
        .unwrap_or(kestrel::SnippetDraftViewModel {
            name: String::new(),
            folder: String::new(),
            trigger: String::new(),
            content: String::new(),
            is_new: true,
        });
    panel.draft_label.set_text(if draft.is_new {
        "New snippet"
    } else {
        "Editing a stored snippet"
    });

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
    let new_button = gtk::Button::with_label("New");
    new_button.set_sensitive(editable);
    new_button.update_property(&[Property::Label("New snippet")]);
    let sender = commands.clone();
    new_button.connect_clicked(move |_| {
        let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::New));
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
    actions.append(&new_button);
    actions.append(&save);
    let action_row = adw::ActionRow::new();
    action_row.set_title("Save");
    action_row.set_subtitle("An empty folder or trigger stores no value for that field.");
    action_row.add_suffix(&actions);
    panel.editor.append(&action_row);

    if snippets.items.is_empty() {
        let row = plain_row()
            .title(if snippets.search_query.trim().is_empty() {
                "No snippets yet"
            } else {
                "No snippets match the search"
            })
            .sensitive(false)
            .build();
        // While stopped, the Library row above says how to start it.
        if snippets.running {
            row.set_subtitle("Fill the editor and press Save, or edit the snippet file directly.");
        }
        row.update_property(&[Property::Label("No snippets to show")]);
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
        let sender = commands.clone();
        let name = item.name.clone();
        edit.connect_clicked(move |_| {
            let _ = sender.try_send(ApplicationCommand::Snippets(SnippetsCommand::Edit(
                name.clone(),
            )));
        });
        controls.append(&edit);

        let delete = gtk::Button::with_label("Delete");
        delete.set_sensitive(editable);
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
    panel.editor.append(&row);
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
    panel.editor.append(&row);
    view
}
