//! The GTK controller, one module per feature, mirroring `runtime/`. Each
//! feature module adds its commands, operations, and handlers to
//! `ApplicationController` and `ControllerState` in its own `impl` blocks.

pub(crate) mod audio;
pub(crate) mod capture;
pub(crate) mod clipboard;
pub(crate) mod command_bar;
pub(crate) mod desktop_entry;
pub(crate) mod features;
pub(crate) mod keep_awake;
pub(crate) mod logging;
pub(crate) mod monitor;
pub(crate) mod overlay;
pub(crate) mod processes;
pub(crate) mod quick_panel;
pub(crate) mod recording;
pub(crate) mod scratchpad;
pub(crate) mod screen_tools;
pub(crate) mod settings;
pub(crate) mod shelf;
pub(crate) mod snippets;
pub(crate) mod speed_test;
pub(crate) mod updates;
pub(crate) mod url_cleanup;
