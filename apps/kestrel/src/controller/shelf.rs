//! The floating shelf: its commands, operations, surface, and tray entry.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::thread;

use adw::{glib, prelude::*};
use kestrel::{ApplicationViewModel, ShelfCommand};
use kestrel_platform::install_handoff::{InstallTarget, Provider};

use super::{
    ApplicationController, ControllerOperation, ControllerState, added_message, present_with,
};
use crate::capture_editor;
use crate::window::{self, ShelfSurface};

/// Loads a shelf image file through the desktop's image loader, within the
/// shelf's image bound.
fn load_shelf_image(path: &Path, max_bytes: u32) -> Result<kestrel::RgbaImage, String> {
    let metadata =
        std::fs::metadata(path).map_err(|_| "That image file is no longer there".to_owned())?;
    if metadata.len() > u64::from(max_bytes) {
        return Err(format!(
            "The image is {} and the shelf accepts up to {}; raise the image limit in the \
             shelf settings.",
            kestrel_core::format_size(metadata.len()),
            kestrel_core::format_size(u64::from(max_bytes))
        ));
    }
    let texture = adw::gdk::Texture::from_filename(path)
        .map_err(|_| "That file is not an image Kestrel can open".to_owned())?;
    let png = texture.save_to_png_bytes();
    kestrel::decode_png(&png).map_err(|error| error.to_string())
}

/// A new screenshot is added to the shelf only when the preference is on.
pub(crate) fn shelf_capture_add<T: Copy>(
    configuration: &kestrel_core::ShelfConfiguration,
    shelf_running: bool,
    captured: Option<T>,
) -> Option<T> {
    (configuration.add_screenshots && shelf_running)
        .then_some(captured)
        .flatten()
}

pub(crate) enum ShelfOperation {
    Add(kestrel_services::shelf::ShelfInput),
    AddClipboard,
    Remove(u64),
    Pin(u64, bool),
    Clear {
        include_pinned: bool,
    },
    SetKeep(bool),
    SetAddScreenshots(bool),
    InstallHandoff {
        target: InstallTarget,
        provider: Provider,
    },
    Move {
        id: u64,
        dest_dir: PathBuf,
        expected: kestrel_platform::file_actions::FileIdentity,
    },
    Rename {
        id: u64,
        new_name: String,
        expected: kestrel_platform::file_actions::FileIdentity,
    },
    Reveal(u64),
}

/// Runs one shelf command from the window, tray, or command line.
pub(crate) fn dispatch(
    controller: &Rc<ApplicationController>,
    application: &adw::Application,
    command: ShelfCommand,
) {
    match command {
        ShelfCommand::Add(input) => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Add(input)),
            "kestrel-shelf-add",
        ),
        ShelfCommand::AddClipboard => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::AddClipboard),
            "kestrel-shelf-clipboard",
        ),
        ShelfCommand::Remove(id) => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Remove(id)),
            "kestrel-shelf-remove",
        ),
        ShelfCommand::Pin(id, pinned) => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Pin(id, pinned)),
            "kestrel-shelf-pin",
        ),
        ShelfCommand::Clear { include_pinned } => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Clear { include_pinned }),
            "kestrel-shelf-clear",
        ),
        ShelfCommand::SetKeep(keep) => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::SetKeep(keep)),
            "kestrel-shelf-keep",
        ),
        ShelfCommand::SetAddScreenshots(add) => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::SetAddScreenshots(add)),
            "kestrel-shelf-screenshots",
        ),
        ShelfCommand::Move {
            id,
            dest_dir,
            expected,
        } => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Move {
                id,
                dest_dir,
                expected,
            }),
            "kestrel-shelf-move",
        ),
        ShelfCommand::Rename {
            id,
            new_name,
            expected,
        } => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Rename {
                id,
                new_name,
                expected,
            }),
            "kestrel-shelf-rename",
        ),
        ShelfCommand::Reveal(id) => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::Reveal(id)),
            "kestrel-shelf-reveal",
        ),
        ShelfCommand::Copy(id) => controller.copy_shelf_item(id),
        ShelfCommand::EditImage(id) => controller.edit_shelf_image(id),
        ShelfCommand::InstallHandoff { path } => {
            controller.prepare_install_handoff(path, application);
        }
        ShelfCommand::ConfirmInstallHandoff { target, provider } => controller.request_operation(
            ControllerOperation::Shelf(ShelfOperation::InstallHandoff { target, provider }),
            "kestrel-shelf-install",
        ),
        ShelfCommand::OpenFloat => controller.open_shelf_float(application),
    }
}

impl ApplicationController {
    /// Opens the floating shelf, or closes it when it is already open.
    pub(crate) fn toggle_shelf_float(self: &Rc<Self>, application: &adw::Application) {
        if self.shelf_float.borrow().is_some() {
            self.close_shelf_float();
            return;
        }
        self.open_shelf_float(application);
    }

    /// Opens the floating shelf and leaves an open one where it is.
    fn open_shelf_float(self: &Rc<Self>, application: &adw::Application) {
        let startup_id = self.activation_token.take();
        if let Some(surface) = self.shelf_float.borrow().as_ref() {
            present_with(&surface.window, startup_id.as_deref());
            return;
        }
        let view_model = self.current_view_model();
        if !view_model.shelf.running {
            self.show_message("Shelf is off; enable files.shelf in the Feature Hub.");
            return;
        }
        let parent = self
            .window
            .borrow()
            .as_ref()
            .map(|view| view.window.clone().upcast::<gtk::Window>());
        let surface = ShelfSurface::new(
            application,
            parent.as_ref(),
            startup_id.as_deref(),
            &self.commands,
            &view_model.shelf,
        );
        let weak_controller = Rc::downgrade(self);
        surface.window.connect_close_request(move |closing| {
            let Some(controller) = weak_controller.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let owned = controller
                .shelf_float
                .borrow()
                .as_ref()
                .is_some_and(|surface| &surface.window == closing);
            if owned {
                controller.shelf_float.borrow_mut().take();
            }
            glib::Propagation::Proceed
        });
        self.shelf_float.replace(Some(surface));
    }

    fn close_shelf_float(&self) {
        let surface = self.shelf_float.borrow_mut().take();
        if let Some(surface) = surface {
            surface.window.close();
        }
    }

    /// Pushes the Shelf item's availability to the tray, if it is open.
    pub(crate) fn publish_tray_shelf(&self, view_model: &ApplicationViewModel) {
        let Some(sink) = self.tray_shelf.borrow().clone() else {
            return;
        };
        sink.publish(kestrel::TrayShelf::from_view_model(view_model));
    }

    fn copy_shelf_item(&self, id: u64) {
        let item = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .shelf_item(id);
        let Some(item) = item else {
            self.show_message("That shelf entry is no longer there");
            return;
        };
        let copied = {
            let window = self.window.borrow();
            if let Some(view) = window.as_ref() {
                window::copy_shelf_content(&view.window, &item.content)
            } else if let Some(surface) = self.shelf_float.borrow().as_ref() {
                window::copy_shelf_content(&surface.window, &item.content)
            } else {
                false
            }
        };
        if !copied {
            self.show_message("The shelf entry could not be copied; check the clipboard session");
        }
    }

    /// Opens a shelf image, or an image file entry, in the capture editor.
    fn edit_shelf_image(&self, id: u64) {
        let (item, limits, text) = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                guard.runtime.shelf_item(id),
                guard.configuration.shelf.limits(),
                guard.runtime.editor_text_recognizer(),
            )
        };
        let Some(item) = item else {
            self.show_message("That shelf entry is no longer there");
            return;
        };
        let loaded = match &item.content {
            kestrel_core::ShelfContent::Image { png, .. } => kestrel::decode_png(png)
                .map(|image| (image, None))
                .map_err(|error| error.to_string()),
            kestrel_core::ShelfContent::File { path, .. } => {
                load_shelf_image(path, limits.max_image_bytes)
                    .map(|image| (image, Some(path.clone())))
            }
            _ => return,
        };
        let (image, source) = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                self.show_message(&error);
                return;
            }
        };
        let parent = self
            .window
            .borrow()
            .as_ref()
            .map(|view| view.window.clone().upcast::<gtk::Window>())
            .or_else(|| {
                self.shelf_float
                    .borrow()
                    .as_ref()
                    .map(|surface| surface.window.clone())
            });
        let Some(parent) = parent else {
            return;
        };
        capture_editor::open(
            &parent,
            None,
            image,
            text,
            self.commands.clone(),
            source,
            Some(limits),
        );
    }

    /// Classifies a file off the GTK thread, then offers the app for its type.
    fn prepare_install_handoff(self: &Rc<Self>, path: PathBuf, application: &adw::Application) {
        let (results, receiver) = async_channel::bounded(1);
        let state = Arc::clone(&self.state);
        let spawned = thread::Builder::new()
            .name("kestrel-shelf-install".to_owned())
            .spawn(move || {
                let result = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .runtime
                    .shelf_install_prepare(&path);
                let _ = results.send_blocking(result);
            });
        if spawned.is_err() {
            log::warn!("kestrel-shelf-install could not start");
            self.show_message("The file could not be checked");
            return;
        }
        let controller = Rc::clone(self);
        let application = application.clone();
        glib::spawn_future_local(async move {
            let Ok(result) = receiver.recv().await else {
                return;
            };
            match result {
                Ok((target, provider)) => {
                    let parent = application.active_window();
                    window::present_handoff(
                        &target,
                        provider.as_ref(),
                        parent.as_ref(),
                        &controller.commands,
                    );
                }
                Err(message) => controller.show_message(&message),
            }
        });
    }
}

impl ControllerState {
    pub(crate) fn run_shelf_operation(
        &mut self,
        operation: ShelfOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match operation {
            ShelfOperation::Add(input) => self.runtime.shelf_add(input).map(added_message),
            ShelfOperation::AddClipboard => self.runtime.shelf_add_clipboard().map(added_message),
            ShelfOperation::Remove(id) => self
                .runtime
                .shelf_remove(id)
                .map(|()| "Shelf entry removed".to_owned()),
            ShelfOperation::Pin(id, pinned) => {
                self.runtime.shelf_set_pinned(id, pinned).map(|()| {
                    if pinned {
                        "Shelf entry pinned".to_owned()
                    } else {
                        "Shelf entry unpinned".to_owned()
                    }
                })
            }
            ShelfOperation::Clear { include_pinned } => {
                self.runtime.shelf_clear(include_pinned).map(|removed| {
                    let entries = if removed == 1 { "entry" } else { "entries" };
                    format!("Removed {removed} shelf {entries}")
                })
            }
            ShelfOperation::SetKeep(keep) => {
                let mut candidate = self.configuration.clone();
                candidate.shelf.keep_across_restarts = keep;
                let message = self.commit_configuration(
                    candidate,
                    config_path,
                    if keep {
                        "Shelf entries are kept across restarts".to_owned()
                    } else {
                        "Shelf entries are cleared on quit".to_owned()
                    },
                )?;
                self.runtime.shelf_set_keep(keep)?;
                Ok(message)
            }
            ShelfOperation::SetAddScreenshots(add) => {
                let mut candidate = self.configuration.clone();
                candidate.shelf.add_screenshots = add;
                self.commit_configuration(
                    candidate,
                    config_path,
                    if add {
                        "New screenshots are added to the shelf".to_owned()
                    } else {
                        "New screenshots are not added to the shelf".to_owned()
                    },
                )
            }
            ShelfOperation::InstallHandoff { target, provider } => {
                self.runtime.shelf_install(&target, &provider)
            }
            ShelfOperation::Move {
                id,
                dest_dir,
                expected,
            } => self.runtime.shelf_move_item(id, &dest_dir, &expected),
            ShelfOperation::Rename {
                id,
                new_name,
                expected,
            } => self.runtime.shelf_rename_item(id, &new_name, &expected),
            ShelfOperation::Reveal(id) => self.runtime.shelf_reveal_item(id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshots_join_the_shelf_only_when_asked_and_running() {
        let mut shelf = kestrel_core::ShelfConfiguration::default();
        assert_eq!(shelf_capture_add(&shelf, true, Some(7)), None);
        shelf.add_screenshots = true;
        assert_eq!(shelf_capture_add(&shelf, false, Some(7)), None);
        assert_eq!(shelf_capture_add(&shelf, true, Some(7)), Some(7));
        assert_eq!(shelf_capture_add::<u64>(&shelf, true, None), None);
    }
}
