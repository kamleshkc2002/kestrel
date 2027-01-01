---
layout: default
title: Features
---

# Features

## Known limits

- Not yet tried on real hardware: keyboard lights, Bluetooth accessory batteries, and the Edit and Copy buttons in screenshot notifications.
- The status overlay needs layer-shell (COSMIC, KDE Plasma, Sway, Hyprland, and other wlroots compositors), so it is unavailable on GNOME.
- The status overlay's Keyboard layout module works on Sway-compatible compositors, KDE Plasma, and X11; elsewhere the module shows why it is unavailable.
- Keyboard shortcuts need the desktop's shortcuts portal (KDE Plasma, GNOME 48+, Hyprland) or X11; elsewhere, bind the command from Copy command in your desktop's shortcut settings.
- Downloads and installs are never automatic: the AppImage can update itself only after **Get update** and **Install and restart** (see [Update check](#update-check)); otherwise download each preview by hand.

## Flatpak

The Flatpak build runs in a sandbox with a small set of permissions. Those permissions and their reasons are listed in [What's stored and sent](privacy.md#flatpak-permissions). Everything else works, and the features the sandbox restricts say so in the Feature Hub:

| Feature | In the Flatpak | Lifts it |
|---|---|---|
| `system.processes` | Unavailable: the sandbox lists only Kestrel's own processes. | Full process access, which is not shipped. |
| `network.listeners` | Limited: sockets owned outside the sandbox have no visible process. | — |
| `camera.preview` | Unavailable: camera devices are not exposed. | `--device=all`. |
| `desktop.appearance`, `files.show-hidden`, `desktop.icons` | Unavailable: desktop settings are private to the sandbox. | dconf access. |
| `files.empty-trash` | Unavailable: the host Trash is outside the sandbox. | Home access. |
| `display.brightness`, `keyboard.backlight` | Unavailable: system settings are read-only in the sandbox. | Writable `/sys`. |
| `clipboard.history` | Unavailable where the compositor filters clipboard protocols: it gives no clipboard access to sandboxed apps. | — |
| `commands.bar` | Limited while Applications, Files, or Windows sources are on: those are outside the sandbox. | Configured file roots. |
| `files.shelf` | Limited for file actions: files from other apps arrive through the document portal. | — |
| `system.monitor` | Limited: the Disk row shows only the mounts the sandbox can see. | — |
| Saved clipboard pins | Available through the desktop's Secret portal; unavailable where the session does not export it. | A desktop that exports the Secret portal. |
| Autostart | Limited: it needs the desktop's Background portal. | A desktop that exports it. |
| Update check | The offer shows **View release**; the Flatpak updates through its store. | — |
| Tray, screen recording, screenshots, quick toggles | Work as described above. | — |

Entering commands from a terminal uses `flatpak run io.github.kamleshkc2002.Kestrel --command <id>`; see [Configuration](configuration.md#flatpak).

## AppImage integration

- A downloaded AppImage runs without an installation. Its tray entry carries the logo at 16, 22, 24, 32, and 48 pixels, so the panel shows Kestrel even though the icon lives inside the mount, and adds the bundled icon theme when the runtime provides `APPDIR`.
- When no desktop entry for Kestrel's application ID exists, Overview offers once: **Add Kestrel to the applications menu** writes `$XDG_DATA_HOME/applications/<app-id>.desktop` with `Exec` and `TryExec` pointing at the AppImage, and its icon under `$XDG_DATA_HOME/icons/hicolor/scalable/apps/`. The docks and screen-sharing dialogs then show Kestrel's icon and name. **Not now** remembers the answer and does not ask again.
- Settings → Applications menu adds or removes the entry later. Removing it removes the entry and icon Kestrel wrote for the AppImage, and only those.
- A self-update replaces the AppImage at the same path, so the entry keeps working. If the AppImage moves, Kestrel rewrites its own entry at the next start; an entry another installation wrote is never changed.
- A Flatpak or an installed copy never offers or writes this entry.

## Monitoring — `system.monitor`

- **Default:** disabled; Essentials enables it.
- **Configuration:** `[monitoring] refresh_interval_millis` (250–60,000; default 1,000), `history_samples` (1–600; default 120), `readouts`, `network_rate_unit` (`bytes` or `bits`; default `bytes`), `per_core_cpu` (default false), `tray_readouts` (up to 3; default none), and `[monitoring.alerts]` rules (`threshold` >0 and ≤100% or ≤150 °C, `sustain_samples` 1–600, `cooldown_seconds` ≤86,400).
- An alert fires only after its reading stays past the threshold for the configured sustain; the Monitoring page offers `sustain_samples` as a duration ("Sustained for": immediately up to 10 minutes) at the refresh interval. An extra reading from a power-source change never makes the battery alert fire sooner than its regular readings would, and other alerts ignore it. Temperature defaults to one minute so brief spikes stay quiet.
- Each alert, battery included, is switched on or off only by its row under Monitoring alerts. The former Battery alerts quick toggle is gone; a configuration that had it off loads with the battery alert off.
- Samples `/proc` and `/sys`; missing backends stay visible with their source reason. History is bounded and kept in memory; process IDs and command lines are excluded.
- Per-core CPU load is grouped into performance and efficiency cores on hybrid processors. Network shows the transfer since monitoring started, and the battery shows its power source, including a paused charge on external power. Where UPower reports power-source changes, plugging or unplugging external power updates the battery reading and its tray item at once; otherwise the reading follows the interval, which still paces regular updates. The battery alert still waits out its configured sustained duration before firing.
- NVIDIA GPUs are read through NVML (`libnvidia-ml.so.1`) when the driver is loaded; a missing library or a driver/library mismatch is shown with its remedy. Accessory batteries (mice, keyboards, headsets, controllers) come from UPower; no serial numbers are read.
- Local addresses appear only after **Show** in the Monitoring panel and are never stored, logged, or exported.

## Audio mixer — `audio.mixer`

- **Default:** disabled; Essentials enables it.
- **Configuration:** `[audio] boost_percent` (100–150; default 130), `output_switch` (`default_output` or `all_streams`), `disconnect_policy` (`preserve_volume` or `reset_volume`), `disconnect_volume_percent` (0–100; default 100), `include_inactive_streams` (default false), `output_priority` (up to 16 device names), `follow_output_priority` (default false), `mixer_favorites` (up to 32 application identities), and `excluded_apps` (up to 32 application identities; empty by default). The ranking, pins, and exclusions are edited in the panel.
- Amplification is bounded by the configured ceiling and a 150% hard cap; process IDs and the Pulse authentication cookie stay private.
- A level change scales every channel by the same ratio, so a stereo or surround mix keeps its balance. A channel that would pass the configured ceiling sits on it and the rest keep their relative levels, so the shown level can end up below the request instead of amplifying a quieter mix.
- The level shown is the level the server reports after the change. A typed level is sent exactly; when a device swallows a change, a bounded retry moves toward the next level the device can represent, and a change the server refuses or does not complete leaves the previous level and reports why.
- Setting an output or stream to 0% also mutes it, and raising it again lifts that mute. A mute you set yourself, here or in another mixer, stays when the level changes.
- Output priority: while followed, the highest-ranked connected output becomes the default when outputs connect or disconnect, or when the ranking changes. A manual choice stands until then. Disconnected devices keep their rank. Only server device names are stored.
- Pinned applications are listed first in their pinned order, keyed by `application.id`, else the process binary, else the application name. Unpinned streams keep the server's order, and a pin applies again when the application returns.
- Applications left out of the mixer stay listed with their level and output but read-only: their volume, mute, and routing cannot be changed from Kestrel, an output switch that moves streams leaves them on their current output, and output-loss repair skips them. Exclusion matches the same identity as a pin; excluding keeps a saved level and pin, and removing the exclusion restores control without a restart. The Audio page lists the saved identities, and each playing stream offers Leave out of the mixer.
- Outputs with more than one port, such as speakers and headphones on one sound card, get a port picker on their row and command bar entries for the ports that are not active, and `kestrel --command audio.output-port-next` cycles the default output's ports. A port the card reports as unplugged is labelled "(unplugged)" and is offered only when it is the active port or nothing else on that output is usable; a card without jack detection lists every port. The sound server moves the default output away from an output whose active port is unplugged, and back once an available port is active.

## Microphone controls — `audio.microphone`

- **Default:** disabled; Essentials enables it.
- **Configuration:** `[audio] input_priority` (up to 16 device names) and `follow_input_priority` (default false), following the output ranking's rules.
- Lists capture inputs (sink monitors excluded); mute state and the default input's level (0–150%) are re-read from the server, and capability evidence carries counts only.
- Recording applications lists each capture stream with its level and mute; a stream reading a sink monitor is labelled as recording system audio. Only the application name and identity are kept.
- Mute toggle: the window switch, `Ctrl+Shift+M`, the command bar, or the tray menu.

## Speed test — `network.speed_test`

- **Default:** disabled; runs only when you start it.
- **Configuration:** `[speed_test] download_megabytes` (1–90; default 25), `upload_megabytes` (0–25; default 10; 0 skips upload), `timeout_seconds` (5–120; default 30).
- Shows the Cloudflare host (which sees your IP), transfer limits, and phase times before sending data; uses HTTPS-only `curl` launched directly, ignores `~/.curlrc`, and supports cancellation. See [What's stored and sent](privacy.md#whats-stored-and-sent).

## Snippets — `snippets.text`

- **Default:** disabled.
- **Configuration:** `[snippets] max_content_bytes` (1 B–1 MiB; default 64 KiB), `clipboard_variable_bytes` (64 B–64 KiB; default 4 KiB), `insert_timeout_millis` (250–10,000; default 2,000), and `preferred_provider` (`auto`, `wtype`, `ydotool`, or `xdotool`; default `auto`).
- A trigger is an optional unique code that starts with a symbol, such as `;addr`. Typing it in the command bar finds the snippet, and Enter inserts it. A trigger never expands while you type in another app.
- Snippets are stored atomically in a mode-0600 file in a mode-0700 directory; files keep the literal `{{...}}` variables.
- The library and editor work without an insertion provider. Insert needs `wtype` on Wayland or `xdotool` on X11; automatic selection uses the provider for the session you are in. Until one is found, the feature shows as limited and Insert stays greyed out with the reason.
- On the Notes page, your saved snippets and their search come first. The library lists snippets alphabetically by name, case- and accent-insensitively, and search results keep that order. The editor opens from **New snippet** or **Edit** and closes after Save or Cancel.
- Insert hides Kestrel and types into the app you were using. If modifier keys stay held or Kestrel keeps the focus, nothing is typed and the window returns with the reason.
- Alt+Up and Alt+Down move the current line or selected lines in the snippet editor; Ctrl+Z undoes a move.

## Command bar — `commands.bar`

- **Default:** disabled.
- A keyboard surface for the app's own features: actions, feature switches, presets, snippets, clipboard history, and your scripts, plus computed answers. Applications, windows, files, and emoji are optional sources, off by default, for when you have no other launcher.
- **Configuration:** `[command_bar] max_results` (5–50; default 12), `enable_applications` (default false), `enable_files` (default false), `enable_scripts` (default true), `enable_emoji` (default false), `enable_windows` (default false), `enable_clipboard` (default true), up to 8 absolute `file_roots`, and scripts with 250 ms–60 s (default 5 s) timeouts and 1 KiB–1 MiB (default 64 KiB) output bounds. Configurations that already list these keys keep their values.
- Search is local and bounded to configured sources; learned ranking stores command IDs, counts, and pins, never queries, window titles, or clipboard entries.
- `kestrel --command command-bar.open` opens the bar as a floating surface without raising the main window, with the search field already focused. Up/Down or Ctrl+N/Ctrl+P select, Return runs the selection (or the first result) and shows the outcome in the bar, and Escape closes it and returns focus to the window you were in. While you type, the bar keeps its key hint; a search with no matches says so. While the feature is off, the bar shows how to turn it on.
- Destructive actions — wiping clipboard history, resetting pins and the learned ranking, clearing the shelf, emptying Trash, and installing an update and restarting — first show a confirmation in the bar naming the action and its effect. Cancel or Escape performs nothing and keeps the query; changing the query, closing the bar, or losing focus also cancels without running it. A Return or keypad Enter that is repeating while the confirmation is open is ignored; a click on Confirm or a fresh press after releasing the key runs the action once. The same actions on their own page and from `kestrel --command` keep their existing confirmation behaviour.
- Tool results include Take screenshot, Edit last screenshot when a capture exists, Read text (OCR), Read QR code, Pick color, Start/Stop recording, and Open scratchpad. Each appears only while its feature is usable; search aliases include `capture`, `grab`, `ocr`, `scan`, `color`, `eyedropper`, and `notes`.
- Results cover built-in actions, feature pages and switches, snippets, clipboard history entries while clipboard history runs, and scripts; with their sources switched on, also applications and their desktop actions, open windows, files, and emoji. Searching a feature's name lists **Open <feature>** first, then its on or off switch; choosing Open shows the page and section that hosts the feature, or the Feature Hub for a feature with no page. Running an application brings its window forward, hides it when it is already in front (where the window backend can minimize), and launches it otherwise.
- Open windows come from COSMIC toplevel management, wlroots foreign-toplevel management (Sway, Hyprland, labwc), the generic Wayland toplevel list (listing only), or EWMH on X11. GNOME exposes no window list to applications, so window results stay off there and the provider row says why.
- Computed answers: arithmetic (numbers may group thousands with a space or an apostrophe and use a comma or period decimal), unit conversion (`12 in to cm`, `12 inches in cm`, `5kg as lb`, or `8 fl oz to ml`: units by abbreviation, name, or plural in American or British spelling, joined by `to`, `in`, or `as`; a unit may be written as two words, accented spellings such as `kilomètres` are folded to plain letters, and the fluid ounce is the US fluid ounce, which the copyable answer says), dates and times, `feb 29` or `days until dec 25`, and colors in `#rrggbb`, `rgb()`, or `hsl()` notation with a swatch.
- The bar is a wlr-layer-shell overlay where the compositor offers the protocol and the build uses gtk4-layer-shell (the AppImage bundles it); elsewhere it is a normal undecorated window. The command bar panel shows which placement is in use and why.

## Window switcher — `windows.switcher`

- **Default:** disabled.
- **Configuration:** `[window_switcher] mode` (`applications` by default, one entry per application using its most recently used window, or `all_windows` for every open window across applications), `include_minimized` (default true), `include_fullscreen` (default true), and `reduce_motion` (default false).
- `kestrel --command windows.switcher` opens a floating list of open windows without raising the main window, in the configured default mode. `kestrel --command windows.switcher.all` opens the same list with every open window across applications. Both appear in `kestrel --list-commands` and run even while Kestrel's main window is closed. Tab or Down selects the next window, Shift+Tab or Up the previous, Return or a row click switches to the selected window and closes, and Escape closes without switching. Keyboard focus stays inside the switcher until it closes, and Escape leaves focus with the previously focused window. Reopening while it is open refreshes the list and keeps a valid selection; closing or losing focus switches nothing.
- With many open windows the list scrolls and keeps the selected row in view on forward, backward, and wrap-around moves without overshooting either end. Reduced motion (the **Reduce motion** switch, or your desktop's disabled-animations setting) skips the highlight and scroll animations and jumps the selected row into place.
- Screen readers announce the switcher and its list; each entry names its application, window title, minimized and fullscreen state, selection, and one-based position (for example "org.example.Notes: Design Notes, active, selected, 1 of 4" or "org.example.Browser: Kestrel Docs, 2 of 4"). Changes to the selection or result count, the empty-list message, and action outcomes such as listing-only activation are announced. Selection is never shown by color alone: the selected row carries a leading arrow, and long titles truncate with an ellipsis without moving controls.
- Entries are ordered most recently focused first, updated from the desktop's focus events and recent switching; focus history is bounded by count and age and stores only window and application identifiers, never window titles. Applications mode shows each application's most recently used window with how many open windows it has; applications with no open windows never appear as blank entries. Minimized windows stay listed and are marked minimized, and switching to one restores it before raising it. Fullscreen windows stay listed with their title when included.
- Closed windows leave the list and the remembered order once the new list arrives, reopening adds one entry, and helper windows without a title or application identifier are dropped. Workspace and display filters are reported unavailable with the reason where the window provider cannot report a window's workspace or display; no current provider reports them.
- Windows come from COSMIC toplevel management, wlroots foreign-toplevel management (Sway, Hyprland, labwc), the generic Wayland foreign-toplevel list, or EWMH on X11. GNOME exposes no window list to applications, so the feature is unavailable there and says why. Where the desktop only offers the generic Wayland list, the switcher lists and orders windows but committing says activation is not supported.
- The surface is a layer-shell overlay where the desktop offers one and a normal undecorated window elsewhere. It never reads input devices or takes a global keyboard grab: keys go only to its own focused surface, and focus loss closes it. Opening shows the already-known window list immediately from memory, keeps an open list on screen if a refresh fails, and adds windows arriving later without changing the selection; while the feature is off or the switcher is closed it runs no timers, polling, or capture, and turning it off releases the provider and its in-memory list. Window titles appear only in the switcher and its accessibility tree: they are never logged, written to learned command ranking, diagnostics, settings export, or crash reports.
- The Shortcuts page offers both actions with Add shortcut, Change key, Copy command, and Remove. Kestrel never claims Alt+Tab or Super+Tab, because the desktop's own switcher keeps them: those combinations are refused with a message asking for a free one instead. Where the desktop exports the GlobalShortcuts portal (KDE Plasma, GNOME 48+, Hyprland) or Kestrel runs on X11, a chosen free combination is registered through the existing shortcut path; elsewhere Copy command puts the exact custom-shortcut line on the clipboard for the desktop's own keyboard settings, which the page explains.
- The tray menu carries **Window switcher** and **Window switcher (all windows)** while the feature runs and the desktop exposes a window list; turning the feature off removes them and closes any open switcher.
- The Settings page's **Window switcher** section edits the default mode, whether minimized windows are included, whether fullscreen windows are included, and whether Reduce motion is on, saving each change at once. It reports the active window provider and what it supports today: list windows and window titles where the desktop exposes a list (COSMIC, wlroots, the generic Wayland toplevel list, X11 EWMH); activate, minimize, and restore minimized on COSMIC, wlroots, and X11, but not on the generic Wayland toplevel list (listing only — activation unavailable); no window list exposed on GNOME; and close, previews, and workspace and display filters as not yet available in this release. Flatpak limitations are named, the keyboard model is explained, and while the feature is off the section offers to turn it on in the Feature Hub.

## Quick panel

- **Configuration:** `[quick_panel] favorites`, up to 24 command IDs from `kestrel --list-commands`, also editable on the Command bar page.
- `kestrel --command quick-panel.open` opens a floating palette of your favorites in saved order. Tools whose feature is off or unavailable stay listed, greyed out, with the reason. Return runs the selected tool and closes the panel; Escape closes it.

## Clipboard history — `clipboard.history`

- **Default:** disabled and requires explicit opt-in.
- **Configuration:** `[clipboard] max_items` (1–1,000; default 100), `max_item_bytes` (1 KiB–16 MiB; default 1 MiB), `max_image_bytes` (1 KiB–64 MiB; default 4 MiB), `max_file_entries` (1–1,024; default 64), `max_total_bytes` (1 KiB–128 MiB; default 16 MiB), `max_age_hours` (1–720; default 24), `clear_seconds` (0–86,400; default 0), `filter_sensitive` (default false), `paste_plain_text` (default true), `history_layout` (`list` or `cards`; default `list`), `paste_keys` (`ctrl_v`, `ctrl_shift_v`, `shift_insert`, or `type_text`; default `ctrl_v`), `keep_pinned` (default false), and `pinned_max_age_days` (1–365; default 90), also editable on the Clipboard page. Up to 32 `[[clipboard.paste_key_overrides]]` entries give one application its own shortcut with `app_id` and `keys` (`ctrl_v`, `ctrl_shift_v`, or `shift_insert`; `type_text` is global only). App IDs are trimmed, matched case-insensitively, and must be unique; an invalid entry is reported and skipped without dropping the others.
- History is memory-only by default and bounded; wipe, lock, sleep, shutdown, and service stop drop retained buffers, and diagnostics carry metadata only. See [What's stored and sent](privacy.md#whats-stored-and-sent).
- Kestrel reads the clipboard only after the session reports a selection change: Wayland data-control selection events, or XFixes selection notifications on X11. Session lock arrives as a logind property change and sleep as the manager's `PrepareForSleep` signal. On a backend that cannot report changes it checks every 250 ms instead, and the Clipboard page says which mode is in use.
- **Saved pins (second opt-in):** "Keep pinned entries across restarts" saves pinned **text** entries in an encrypted file in the data folder. Outside a sandbox the key lives in the desktop keyring (Secret Service). In the Flatpak the key is derived with HKDF-SHA-256 from the desktop Secret portal's per-application secret and a fresh random salt in each file's header. Image and file pins stay in memory and say so. Saved pins obey the global count, per-entry, total-byte, and saved-pin age bounds, and a history wipe removes them. Without an unlockable keyring, or without the Secret portal in the Flatpak, pinning keeps working in memory with the remedy shown. A truncated, corrupt, re-keyed, or other-format file is not loaded: the page says "Saved pins could not be read" and offers Reset (delete the file, and outside a Flatpak its keyring item) or Keep. **Delete saved pins** shows the count and byte estimate, asks first, removes the file and, outside a Flatpak, the keyring item, and verifies the file is gone. In the Flatpak the application secret cannot be deleted: Delete and Reset remove the file and start the next save with a fresh salt, but a copy of the file recovered from a backup keeps its salt and stays readable. See the [decision](privacy.md#saved-clipboard-entries-threat-model-and-decision).
- Copying an entry again moves it to the top; pinned entries keep their place. Wipe history and Clear unpinned ask first and state how many entries go; anything copied while the prompt is open is kept.
- Search highlights matches. Ctrl+N and Ctrl+P move through results and Return copies the selected entry, or the first one when none is selected.
- Shift+Return, or Paste on an entry, releases the shortcut's modifiers while the window still holds the focus, then hides every window so focus returns to the previous application. `paste_keys` chooses what happens next: Ctrl+V, Ctrl+Shift+V, or Shift+Insert puts the entry on the clipboard exactly as Copy does and sends that one paste keystroke; Type the text stages nothing and types the entry's text directly, which is the choice for desktops where the paste shortcut arrives as a plain letter. A shortcut paste gives the insertion provider only the key combination, never the entry. Type the text works for text entries only and types multi-line text line by line, so each line runs in a terminal; image and file entries are copied to the clipboard with a message to paste them by hand, and an entry above the `[snippets] max_content_bytes` bound is refused without typing. Waits are bounded for both methods: the paste is abandoned when modifiers stay held or the window keeps focus, and a shortcut paste also stops when the clipboard changes first. Lock, sleep, history wipe, and history stop end a pending paste without delivering anything. Without a verified insertion provider the Paste action is unavailable with the reason and Return still copies. When the method is a shortcut, Kestrel reads only the active window's application ID (never its title) before sending and chooses a configured rule for that application, then a built-in terminal list (Ctrl+Shift+V), then the default. Where the desktop exposes no active window, the lookup takes too long, or it fails, the default is used and the paste still runs.
- **Paste as plain text** on a text entry strips escape sequences and trailing whitespace exactly like plain copy, sends the configured paste action, and then puts back the clipboard content from before the paste while the staged text is still live; a newer copy made during the paste is kept instead. Where the previous content is not available to restore (never captured, filtered as sensitive, over the size bound, or wiped), the action says so and pastes nothing. On Wayland data-control the restore follows the destination's first read when it arrives, with a 400 ms upper bound; on X11, where reads cannot be observed, it waits the same 400 ms bound. Abandonment covers the focus and modifier handoff and replacement of the staged selection; a switch between two other applications while Kestrel is already unfocused is not detected. The entry keeps its place in history, and the restore adds no duplicate entry.
- Clipboard writes whose offered types carry a temporary marker (`x-kde-passwordManagerHint` set to `secret`, or `application/x-kde-onlyReplaceEmpty`) are skipped without reading their content. If the selection they replaced returns within a few seconds it becomes the current entry again without a duplicate. Backends that cannot list offered types capture every write, and the Clipboard page says so.
- Previews lay JSON out one value per line. Image previews offer Copy text, which reads the image with the local `tesseract` executable; the text goes to the clipboard only and is neither retained nor logged. Without Tesseract the preview says what to install.
- Cards name the source app only when the clipboard backend reports a reliable owner; none does today, so cards say "Source app unknown".

### Clean links

- The Clipboard page has a link field and a live result. Paste or type one http or https link to see each tracking parameter that will be removed (`key=value`) and the cleaned link; the rest of the link keeps its exact bytes, including percent-encoding, case, and the fragment.
- Copy cleaned link puts the result on the clipboard. A link that is not http or https, or is malformed, shows a typed error and leaves the original text untouched.
- **Configuration:** `[url_cleanup] automatic` (default false), `extra_global`, and `[[url_cleanup.sites]]` entries with `host`, `enabled`, and `params`, also editable on the Clipboard page. Parameter names are comma separated and may end in `*` for a prefix match. A site rule matches its host and subdomains. Turning a site off keeps its parameter names.
- Automatic cleanup is off by default. When it is on and clipboard history is running, a copied link is replaced with its cleaned form and only the cleaned link is retained. It acts only when the clipboard holds exactly one link: a single line with no other text. Multi-line lists, files, images, and a link that changes during the read are left alone.
- The command bar action "Clean link on clipboard" cleans the current clipboard text by the same single-link rule and says the clean link is ready to paste, naming up to three removed parameters and then "and N more". Built-in rules cover common tracking parameters and common sites; the rules live in `config.toml` and nothing leaves this computer.

## Screenshots — `capture.screenshot`

- **Default:** disabled; Balanced and Everything enable it. Nothing is captured until you press a capture button or run `kestrel --command capture.screenshot` / `capture.screen`.
- **Providers:** the Screenshot portal where the desktop exports it (GNOME, KDE Plasma, COSMIC): "Choose in dialog" opens the desktop's own capture UI, and "Screen" asks once for screenshot permission; `grim` with `slurp` for area selection on wlroots compositors such as Sway and Hyprland, where a drag selects an area and a single click selects the whole display under the pointer; core X11 for the focused window or the whole screen on real X11 sessions.
- **Configuration:** `[capture] max_entries` (1–200; default 30), `max_total_megabytes` (1–2,048; default 256), `max_age_hours` (1–720; default 168), and `after_screenshot` (`"notify"` by default, `"edit"`, or `"nothing"`), also editable on the Capture page. Notifications offer **Edit** and **Copy** buttons when the desktop notification service supports actions; clicking the notification opens the Capture page.
- Recent captures are PNG files in `$XDG_DATA_HOME/kestrel/captures` (folder 0700, files 0600); the oldest go first when a limit is reached, and Clear all removes every saved capture (other files in the folder stay). Temporary files a portal leaves behind are deleted after import. Refresh in the header re-lists the folder, so captures another program added or removed appear without a restart. See [What's stored and sent](privacy.md#whats-stored-and-sent).
- Each capture can be copied as an image, saved elsewhere, deleted, or edited. **Copy text** reads a recent capture with the screen tools' Tesseract language and time limit and puts the recognised text on the clipboard without keeping it; the editor offers the same action for the open screenshot. Without Tesseract the action is unavailable and shows the same installation remedy as the screen tools; a capture with no text says "No text found in this capture" and copies nothing. The editor crops, draws boxes, arrows, and highlights, spotlights areas, redacts regions, adds space around the screenshot, and takes pasted images; the original capture stays until you delete it.
- **Redact:** the menu beside the toolbar picks **Black box** or **Erase**, which fills the area with the colour around its edge so the content looks removed. Either way the saved copy holds one opaque colour there, so nothing of the original survives. **Text only** hides just the words Tesseract finds in the dragged area (each with a little padding), read on this computer with the screen tools' OCR language and time limit; one Undo removes them all. Without Tesseract the switch is unavailable and says why. Both choices are kept until quit.
- **Spotlight:** drag one or more areas to keep them bright and dim the rest of the screenshot; overlapping spotlights are never dimmed twice. The Dim slider (10–90%, default 60%) appears while Spotlight is selected and sets the strength for every spotlight. Boxes, arrows, and highlights are never dimmed, and Undo removes the last spotlight like any other edit.
- **Canvas:** the Canvas button adds space on any side (up to 4,096 pixels each, 64 megapixels in total) in white, black, transparent, or a custom colour. Edits keep their place when the canvas changes, and closing the panel records one Undo step.
- **Paste image:** Paste image or Ctrl+V adds the clipboard's image (up to 64 megapixels, 16 per edit) centred on the canvas, shrunk to fit if needed. Drag it to move it and drag a corner to resize it without stretching; Place, Enter, or picking another tool fixes it as an edit that Undo removes, and Escape cancels it. Pasted images count as part of the picture, so Spotlight dims them like the screenshot.

## Screen tools — `capture.text`, `capture.qr`, `capture.color`

- **Default:** disabled; Balanced and Everything enable all three. Each tool is its own feature and fails on its own: reading text needs Tesseract (`sudo apt install tesseract-ocr tesseract-ocr-eng`), and all three need a screenshot provider (see Screenshots).
- **Use:** the Screen tools buttons on the Capture page, or `kestrel --command capture.text` / `capture.qr` / `capture.color`. One frame is taken through the screenshot provider, and a selection view opens with a magnifier: drag an area to read (or read the whole frame), or click a pixel for its color. Arrow keys move the cursor and Enter confirms. Where the Screenshot portal offers its color picker, colors come from the desktop's picker.
- **Configuration:** `[screen_tools] ocr_language` (Tesseract codes such as `eng` or `eng+deu`; default `eng`) and `ocr_timeout_seconds` (5–120; default 30), also editable on the Capture page.
- Everything runs on this computer: text through the `tesseract` executable, QR codes in-process. The frame stays in memory only while you select and is dropped once reading starts or you cancel; results stay until cleared and are not written to disk. Text and QR results copy to the clipboard, web addresses in QR codes open in your browser, and colors copy as HEX, RGB, or HSL. Copying puts them on the clipboard, where clipboard history keeps them if it is on.

## Screen recording — `capture.recording`

- **Default:** disabled; Balanced and Everything enable it. Nothing is shared until you press Screen, Window, or Area; the desktop's ScreenCast dialog asks every time, and is never asked to remember the choice.
- **Needs:** a ScreenCast portal backend (GNOME, KDE Plasma, COSMIC, wlroots), PipeWire, and GStreamer with its PipeWire, Base, and Good plugins (`sudo apt install gstreamer1.0-pipewire gstreamer1.0-plugins-base gstreamer1.0-plugins-good`). The feature names whichever piece is missing. GStreamer is the only piece needed for this feature; everything else starts without it.
- **Sources:** a screen or a window as the desktop offers; Area shares a screen, then shows its current frame so you can drag the region to keep.
- **Audio:** System audio and Microphone (the default input) are separate opt-in switches, each recorded as its own Opus track. Under Sound from, System audio records all apps or just one, remembered in `[recording] system_audio_app`; streams that app opens later join the track, and while it plays nothing the track stays silent. Recording one app needs a PipeWire audio server and the GStreamer PipeWire plugin, and captures its streams without changing where it plays. When the saved app cannot be recorded alone in this session, the System track is left out so other apps stay out of the take. A track that fails or disconnects is marked in the panel and the rest of the recording continues.
- **Configuration:** `[recording] framerate` (10–60; default 30), `cursor` (default true), `system_audio`, `system_audio_app` (an application identity; unset records all apps), `microphone` (default false), also editable in the panel.
- Recordings are VP8 WebM files in `$XDG_VIDEOS_DIR/Kestrel` (usually `~/Videos/Kestrel`), written as a hidden `.partial.lock` file (0600) and renamed only once complete. Discard, failures, and leftovers from a crash remove the partial file; earlier recordings are never touched. Pause leaves the paused time out of the file. Refresh in the header re-lists the folder, so recordings another program added or removed appear without a restart. See [What's stored and sent](privacy.md#whats-stored-and-sent).
- Stop, disabling the feature, and quitting save the take; the desktop ending the share saves what was recorded and says so. Recording stops and saves when less than 512 MiB of disk space remains.
- A running recording is visible and stoppable outside the Capture page: the status bar overlay and the Overview Record tile show its timer with Stop, and the tray menu's first item and tooltip show it too. A recording always shows its timer and Stop button while it runs, unless the overlay's Recording item is off.
- **Trim:** each recent recording has Trim, which opens its timeline with Start and End handles and a preview of the frame at either point. Export writes the kept range, re-encoded as VP8/Opus WebM with every track, to a file you choose, through a hidden partial file renamed once complete. Cancelling or a failed export removes that file, and it is locked while the export runs so another Kestrel starting up leaves it alone; the recording itself is never changed. Disabling the feature or quitting cancels a running export.

## Scratchpad — `notes.scratchpad`

- **Default:** disabled; Balanced and Everything enable it. Open it with `kestrel --command scratchpad.open`.
- **Configuration:** `[scratchpad] max_notes` (1–50; default 20), `max_note_bytes` (1 KiB–1 MiB; default 256 KiB), and `max_age_days` (0–365; default 0, never), also editable on the Notes page.
- Tabbed notes autosave shortly after you stop typing to `$XDG_DATA_HOME/kestrel/scratchpad.json` (folder 0700, file 0600, replaced atomically). A failed save shows a warning in the panel; an unreadable file is kept aside as `scratchpad.json.corrupt-<time>`. See [What's stored and sent](privacy.md#whats-stored-and-sent).
- Alt+Up and Alt+Down move the current line or selected lines; Ctrl+Z undoes a move and restores the selection.
- Shift+Return continues a bulleted, numbered, or task list: the new item gets the same bullet, the next number (later numbers shift up), or an unticked `[ ]`. On an empty item it ends the list.
- Preview renders the note's Markdown, with each `- [ ]` or `- [x]` task as a checkbox; clicking one changes only that task's marker in the note. Export writes the selected note to a file you choose. Notes past the age limit are listed and removed only after you confirm. Note text never enters the configuration file or its export.

## Shelf — `files.shelf`

- **Default:** disabled; Balanced and Everything enable it. `kestrel --command shelf.open` opens the floating shelf and closes it again when it is already open; `shelf.page` shows the Shelf page, `shelf.clear` removes unpinned entries, and `shelf.add-clipboard` adds the clipboard's text, link, or files. The tray's Shelf item and the page's Open floating shelf button open the floating shelf, and the page header and the command bar offer the same actions.
- **Floating shelf:** an undecorated 360 × 480 surface at the right edge of the screen, centred vertically where the desktop offers a layer-shell overlay and a normal window otherwise. It stays open while another application has focus, so you can drag into it from there. Escape, the close button, and `shelf.open` again close it; the Pin button keeps it open. Dragging a row out hides the surface after 400 ms outside it, without cancelling the drag, so it stops covering the destination; bringing the drag back before then keeps it open, and a pinned surface never hides. When the drag ends, a hidden surface closes.
- **What it holds:** files by path reference, text, single-line http(s), mailto, and file links, and images. Dropping several files adds one row per file, and a dropped web link becomes a link entry. Dragging a row out offers it to another application as a copy: a file entry offers the original file (the receiving app decides what to do with it), a link offers both text and a URI list, and an image offers its texture. The drop stays open until the source finishes delivering the data.
- **Bounds:** `[shelf] max_items` (1–200; default 50), `max_text_megabytes` (1–4 MiB; default 1), `max_image_megabytes` (1–64 MiB; default 16), and `max_age_hours` (0–720; default 0, never). An entry beyond a size bound is refused with the limit, and a full shelf drops its oldest unpinned entry. Pinning keeps an entry through clears, expiry, and the count bound. Adding a file or text already on the shelf moves its row to the top instead of adding it twice.
- **Kept across restarts:** off by default, so entries last only while the application runs. The switch on the Shelf page stores links, text, and file locations in `$XDG_DATA_HOME/kestrel/shelf.toml` (0600 file, 0700 folder, replaced atomically). Images are never saved. Turning the switch off deletes the file; an unreadable one is kept aside as `shelf.toml.corrupt-<time>` and the shelf starts empty. See [What's stored and sent](privacy.md#whats-stored-and-sent).
- **Screenshots:** the capture editor's Add to shelf button keeps the edited image on the shelf, as a file reference when it came from a file and as image data otherwise. The Shelf page's Add new screenshots switch (`[shelf] add_screenshots`, off by default) adds every screenshot you take to the shelf as a file entry. Image entries, and file entries ending in png, jpg, jpeg, or webp, have an Edit button that opens the capture editor on that image; a missing or too-large file shows a message instead.
- **Packages and disk images:** a file entry ending in deb, rpm, flatpakref, flatpak, snap, iso, or img has a button that hands it to the app your desktop uses for that type. The button names the app, and a confirmation names the file, its type, and that app before it opens; the app may ask for your password and takes over from there. The file is not copied, changed, or deleted, and a type with no app shows what to install instead. The command bar's "Install a package or open a disk image…" entry does the same for a file you choose.
- **File actions:** a file row's More actions menu moves, renames, and shows the file. **Move to…** asks for a folder and says whether the file moves in one step ("Same drive") or is copied, checked, and then removed ("Another drive"); a copy that cannot be verified leaves the original alone, and a copy whose original cannot then be removed, or has changed since it was copied, says both copies exist. A copy, like a saved image, is written into a new file that only this action created and only then takes its name, so a name already in the folder, a symbolic link included, is never written through or removed; a copy never replaces an existing name, and a saved image replaces one only after the save dialog asks. **Rename…** checks the name as you type, refuses a name already in the folder, and keeps the file in its folder. Before either action changes anything, the file's identity is compared with the one the row showed, so a file replaced or changed in the meantime is reported instead of acted on. A folder that would cross to another drive is not moved; your file manager can do that. A symbolic link is moved as a link, never followed.
- **Show in:** a file row's menu selects the file in your file manager through the desktop's file manager interface. When that interface is missing, the file's folder opens in your folder app instead, and the menu item's tooltip says so. The item is named after your folder app, or "Files" when the desktop does not name one.
- **Saving copied images:** image entries in the clipboard history have Save as…, which offers `clipboard-<time>.png` in your Pictures folder and writes the retained image as a PNG within the clipboard image size limit. The save dialog asks before replacing an existing file, and nothing is written until you choose a place.
- File entries say Missing when the original path no longer exists. Outside an explicit move or rename, the file is never copied or changed.

## Camera preview — `camera.preview`

- **Default:** disabled; Balanced and Everything enable it. The camera stays off until you press Start.
- Lists cameras from sysfs without opening them, then opens the chosen one through V4L2 at 640 × 480 (MJPEG, else YUYV) only while the preview runs. Stop, closing the window, and disabling the feature turn the camera off.
- Distinct states for no camera, no permission (log in at the computer's own seat or join the `video` group), a camera another application holds, and a camera that disconnects mid-preview. Frames stay in memory and are never recorded or saved.

## Processes — `system.processes`

- **Default:** disabled; Balanced and Everything enable it. Open it with `kestrel --command processes.open`.
- **Configuration:** `[processes] refresh_millis` (1,000–10,000; default 2,000) and `max_rows` (rows shown, 10–500; default 100), also editable on the Processes page.
- Rows show the executable, PID, start time in clock ticks since boot, owner, CPU, and resident memory, busiest first; search covers every process by name, executable, owner, or PID. Command lines and environments are never read.
- End (SIGTERM, then a 3 s wait) and Kill (SIGKILL) apply only to your own processes. Kernel threads, other users' processes, PID 1, your systemd manager, and this app itself show the reason instead. Each action asks for confirmation naming the executable, PID, owner, and signal.
- A pidfd is opened and the start time is checked again before every signal, so a PID reused by another process is refused. Without pidfd support (Linux 5.3+), the list still works, End, Kill, Restart, and Stop owner are hidden, and the panel says why.
- Restart appears for systemd user services (`systemctl --user restart`) and apps the desktop launched into their own `app-…scope` (SIGTERM to every process in the scope, then a relaunch from the desktop entry). Force restart sends SIGKILL to anything still running after 5 s. Services in `session.slice` are never restarted.

## Open ports — `network.listeners`

- **Default:** disabled; Balanced and Everything enable it.
- **Configuration:** no feature-specific keys; the list refreshes every 2 s while enabled and holds at most 1,024 sockets.
- Lists TCP and UDP listeners from `/proc/net` with the owning process when its sockets are visible to you. Each row copies the port, address, or PID. When a browser is installed, TCP listeners on a loopback address open at that address (for example `http://127.0.0.1:8765/`), and listeners on every address open at `http://localhost:<port>/`.
- Stop owner uses the same confirmed End flow; listeners owned by other users show the reason. Addresses stay in the window and are dropped when the feature is disabled.

## Quick toggles

- **Desktop dark mode:** switches COSMIC's own light and dark mode on COSMIC, and GNOME's color scheme elsewhere. COSMIC's automatic day/night switching may change it back.
- **Kestrel window style:** on COSMIC, Light and Dark apply COSMIC's own light or dark colours to the window, and System follows COSMIC's switch live without a restart. Elsewhere, a custom GTK style sheet can override the window colours.
- **Keep awake:** keeps the computer from idling or sleeping for a chosen time: 15 or 30 minutes, 1, 2, 4, or 8 hours, a custom whole-minute length from 1 minute to 24 hours, or until you turn it off. Overview shows the time left and when it ends; the tray's **Keep awake** menu starts any preset or stops the session, and its label shows the time left while a timed session runs; the status bar overlay can also show the time left with a stop button. When a timed session ends one "Keep awake ended" notification is sent, and the computer can sleep and lock again. Stopping it yourself sends no notification. The command line starts a preset with `keep-awake.start-15m`, `keep-awake.start-30m`, `keep-awake.start-1h`, `keep-awake.start-2h`, `keep-awake.start-4h`, `keep-awake.start-8h`, or `keep-awake.start-until-stopped`, accepts a custom length such as `keep-awake.start-90m`, and stops it with `keep-awake.stop`. The command bar offers the same starts and a Stop entry while it runs.

## Desktop integration

- The normal window is always available; the tray is optional. Tray icon (`app.status-notifier`) is on by default and can be turned off in the Feature Hub, which removes the tray icon and readout icons at once; presets leave it as you set it.
- The close button asks the first time the window closes whether to keep running in the background or quit, and remembers the answer. Keeping it running minimizes to the taskbar, so monitoring, clipboard history, and recordings keep working; launching again, the tray, or `window.show` brings the window back. Some docks' Quit sends the same close request, so it reaches the same question. **Quit Kestrel** in the app's menu (the desktop entry's action), the tray's Quit, the Quit row on the Settings page, and Ctrl+Q always quit. Settings → Close button (`[ui] close_action`) offers "Ask the first time", "Minimize to the taskbar", and "Quit". Minimizing turns off a running camera preview. Picking Quit quits the whole application, including an open command bar or quick panel.
- The StatusNotifierItem tray (open, refresh, toggle microphone mute, a Keep awake menu while that toggle runs, quit) registers when a compatible host exists, and the window works either way. KDE Plasma, XFCE, Cinnamon, MATE, Budgie, LXQt, COSMIC, and SNI-capable bars provide one; GNOME needs the AppIndicator extension. Each readout marked **Tray** in Settings (up to three) gets its own tray icon showing its label and current value; clicking it opens the window, and its menu shows the full reading. Hosts that support tooltips also show the reading on hover; COSMIC shows no tray tooltips.
- See [Keyboard shortcuts](#keyboard-shortcuts) for `global.shortcuts` and `kestrel --command`.

## Status bar overlay — `overlay.status`

- **Default:** disabled. Turn it on in the Feature Hub, and choose its modules under Settings → Status bar overlay.
- A small pill at the top centre of the screen that appears only while one of its modules has something active, and disappears otherwise. It takes the keyboard only when you click into it, only its own area takes the pointer, and it reserves no screen space.
- **Recording:** while a screen recording runs, its running time (or Paused) with Pause/Resume and Stop buttons. A recording always shows its timer and Stop button while it runs, unless the overlay's Recording item is off, and it is the only item shown while the overlay itself is off.
- **Alerts:** each active monitoring alert with its reading, such as "CPU is 95%"; clicking it opens the Monitoring page.
- **Microphone muted:** shown while every microphone input is muted (needs `audio.microphone`); clicking it unmutes them.
- **Volume:** after the active output's volume or mute changes, its type, a level slider, and mute; needs `audio.mixer`.
- **Microphone level:** after the default input's mute or level changes, a fader, mute, and an editable percentage; needs `audio.microphone`.
- **Keyboard light:** after the keyboard light changes, a slider whose icon turns it off and on; needs the Keyboard light quick toggle.
- **Keyboard layout:** after the keyboard layout changes, its short name, such as "US", "DE", or "FR (AZERTY)", for a few seconds. It reads Sway-compatible compositor IPC, KDE Plasma's keyboard service, or X11 XKB state notifications; elsewhere the module is unavailable and says why.
- **Keep awake:** while a timed Keep awake session runs, the time left and a stop button; needs the Keep awake quick toggle.
- **Accessory batteries:** while a mouse, keyboard, headset, or other accessory that isn't charging runs at or below the warning level, its icon and percentage in amber, or in red at the critical level; a device also shows briefly when it connects or starts or stops charging. Needs Monitoring and UPower, and never shows a device's name.
- These controls show for 3 seconds after a change and stay while the pointer is over the overlay. Changes made elsewhere, including from hardware keys or another mixer, are noticed within half a second.
- Each module reads the state its feature already publishes, so a module that is off, or whose feature is off, costs nothing; the keyboard layout module watches its source only while the overlay and module are on. Switch modules under Settings → Status bar overlay (`[overlay] recording`, `alerts`, `microphone`, `volume`, `microphone_level`, `keyboard_light`, `keyboard_layout`, `accessories`, `keep_awake`, plus `accessory_warning` and `accessory_critical` for its levels, default 20 and 10).
- **Needs:** a desktop that lets apps place a layer-shell surface (COSMIC, KDE Plasma, Sway, Hyprland, and other wlroots compositors) and a build with gtk4-layer-shell; the AppImage bundles it. Elsewhere the feature shows as unavailable with the reason, and the window, tray, and shortcuts work as usual. It appears on the display the compositor chooses.

## What's new after an update

- After an update that changes a feature you have on (or the app as a whole), Overview shows a banner once; **Show** lists this release's notes with your features first and the rest folded under Other changes. Updates that change nothing you use show no banner.
- Settings → What's new reopens the notes at any time, and its switch (`[startup] whats_new`, default true) turns the banner off.
- The notes are bundled and read locally. The last version you ran is kept in `$XDG_STATE_HOME/kestrel/last-version`; a first run records it without a banner.

## Update check

- Off until you agree. Overview asks once with **Check** and **No thanks**, and the answer is saved; first-run setup offers the same switch on its final page, and Settings → Updates can change it at any time.
- **Configuration:** `[updates] check` (`unasked`, `enabled`, or `disabled`).
- While enabled, the first check runs shortly after launch and a check is due once a day from the last attempt, successful or not. Check now starts one immediately.
- The request goes to `api.github.com` for the recent releases; GitHub sees your IP address and curl's user agent. A pre-release build is offered a newer pre-release or stable release, and a stable build only newer stable releases. Drafts and tags that are not `v<semver>` are ignored.
- A newer version appears in a banner on Overview with **View release** and **Dismiss**, in the tray menu, and in Settings → Updates with its status and Check now. Dismiss hides the banner until an even newer version appears; the tray and Settings keep showing the offer.
- The last attempt, the last result, and the dismissed version are kept in `$XDG_STATE_HOME/kestrel/update-check`. See [What's stored and sent](privacy.md#whats-stored-and-sent).

### Installing an update

- This works only when running from the AppImage, which is replaced beside itself; an installed copy updates from the release page by hand. Settings says so when it can't.
- **Get update** in the Overview banner, Settings → Updates, the command bar, or the tray's **Update available: {version}** entry starts the download; nothing downloads on its own. The banner shows the progress and **Cancel**, which stops it and removes the temporary files.
- The download is checked against the release's signature before it can be installed; a mismatch leaves **Try again**. **Install and restart** moves the new AppImage into place and relaunches the app. If a screen recording is running, a confirmation comes first; restarting stops it and the take so far is saved.
- The replaced AppImage is kept beside the new one, so Settings → Updates → **Previous version** → **Go back** returns to it and restarts. It is kept until the next update or a rollback.
- The staged file and its `.previous` companion live beside the AppImage; see [What's stored and sent](privacy.md#whats-stored-and-sent).

## Diagnostic logs

- **Configuration:** `[logging] debug` (default false), `retention_days` (1–30; default 7), and `max_total_megabytes` (1–100; default 20), also editable under Settings → Diagnostic logs.
- Warnings, errors, and features starting, stopping, or changing capability are kept in `$XDG_STATE_HOME/kestrel/logs` (usually `~/.local/state/kestrel/logs`; debug builds use `kestrel-devel`). The folder is 0700 and files are 0600. A new file starts each day, or when a file reaches a quarter of the size limit.
- Debug logging adds operation names and timings. It applies at once, and `KESTREL_LOG=debug` turns it on for one run without changing the setting.
- Files older than the retention period are deleted at startup and every hour, and the oldest go first when the folder passes the size limit. Settings shows the folder with **Open folder** and **Clear logs**.
- Logs never record clipboard, snippet, or note text, OCR or QR results, command-bar searches, window titles, network addresses, or paths in your home folder, and never leave the computer. A failed operation is logged by name only, such as `kestrel-audio-output-switch failed`; its reason, which can name a process or device, appears only in the window. When run from a terminal, warnings and errors also appear there. See [What's stored and sent](privacy.md#whats-stored-and-sent).

## Keyboard shortcuts

The Shortcuts page sets keys up without editing files: **Add shortcut** picks an action and records a key combination, and each binding has Change key, Copy command, and Remove. Keys are registered where the desktop allows it (see [Keyboard shortcuts](#keyboard-shortcuts--globalshortcuts)); elsewhere the page explains how to add each one as a custom shortcut.

`kestrel --command <id>` sends one action to the running instance; when none is running, the app starts, opens its window, and runs the action. Bind it in your desktop's custom-shortcut settings (GNOME Settings → Keyboard → Custom Shortcuts, KDE System Settings → Shortcuts → Add Command, COSMIC Settings → Input devices → Keyboard → Keyboard shortcuts → Custom shortcuts, or your compositor config). Copy command on the Shortcuts page copies a line that starts this installation — the AppImage's absolute path, `flatpak run <app id>` inside the Flatpak, or the running executable's path for a development build — followed by `--command <id>`. From a terminal, the same IDs work as:

```bash
kestrel --command command-bar.open        # floating command bar
kestrel --command quick-panel.open        # floating palette of favorite tools
kestrel --command clipboard.quick-paste   # window with clipboard history search focused
kestrel --command microphone.toggle-mute
kestrel --command audio.output-next
kestrel --command toggle.power.keep-awake
kestrel --list-commands                   # every ID with a description
```

IDs cover the window, command bar, quick panel (`quick-panel.open`), clipboard quick paste, scratchpad (`scratchpad.open`), capability refresh, audio output cycling, microphone mute, speed test, screenshots (`capture.screenshot`, `capture.screen`, `capture.edit-last`), screen tools (`capture.text`, `capture.qr`, `capture.color`), recording (`recording.start`, `recording.stop`), the process inspector (`processes.open`), clipboard wipe and clear, presets, and every quick toggle (`toggle.<feature-id>`). The command bar offers the same tool actions when their features are usable. The exit status says what happened:

| Status | Meaning |
|---|---|
| 0 | Sent to the running instance |
| 2 | Unknown or malformed ID, or bad arguments |
| 3 | The action's feature is disabled; enable it in the Feature Hub |
| 4 | The action's feature is unavailable on this system; the window shows why |
| 5 | The action's feature is enabled but not running |

### Keyboard shortcuts — `global.shortcuts`

- **Default:** disabled; enabling it in the Feature Hub registers the configured bindings.
- **Providers:** the `GlobalShortcuts` portal where the desktop exports it (KDE Plasma, GNOME 48+, Hyprland), which may ask you to confirm or change each key; `XGrabKey` on real X11 sessions, which reports a combination another client already holds. Other sessions show the feature as unsupported and point to Copy command.
- **Configuration:** up to 32 bindings, edited on the Shortcuts page or in the configuration file; each `trigger` needs at least one modifier (`CTRL`, `ALT`, `SHIFT`, `LOGO`) plus an XKB key name, and a key or action already bound is refused. Defaults:

```toml
[[shortcuts.bindings]]
command = "window.show"
trigger = "LOGO+ALT+k"

[[shortcuts.bindings]]
command = "microphone.toggle-mute"
trigger = "LOGO+ALT+m"

[[shortcuts.bindings]]
command = "audio.output-next"
trigger = "LOGO+ALT+o"
```

- The window lists each binding with its state (active, waiting, in use, not registered); a saved change registers at once. Disabling the feature releases the portal session or every grab.

### Launcher script commands

Actions can run from your own launcher as script commands. The scripts are generated from `kestrel --list-commands`:

```bash
bash scripts/launcher-commands.sh              # Vicinae: ~/.local/share/vicinae/scripts/kestrel
bash scripts/launcher-commands.sh --raycast    # @raycast directives for other Raycast-compatible launchers
bash scripts/launcher-commands.sh --dir DIR    # another script directory
bash scripts/launcher-commands.sh --uninstall  # remove them
```

- Each script runs `kestrel --command <id>` with the installed binary's absolute path, under the action's own title, such as "Open the process inspector" or "Toggle Keep awake". Vicinae finds them by title, by "kestrel", or by ID.
- Scripts use compact mode. Success stays quiet, and when the action cannot run the launcher shows a one-line reason: the feature is off, unavailable on this desktop, or on but not running. The window shows the full reason.
- When the app is not running, the script starts it, which opens the window and runs or explains the action there. The script returns after three seconds and leaves the app running.
- Only files this script wrote are replaced or removed. Run it again after updating so new actions appear; `command-bar.open` is left out.

## Removing Kestrel

- Settings → Remove Kestrel's data… opens a review of every file and folder Kestrel keeps, with sizes: the configuration, data, state and cache folders, recordings, the autostart entry, the desktop entry and icon, launcher scripts, and the binary.
- Settings, data, logs, the cache, and the autostart entry start selected. Your recordings and the binary start unchecked: selecting them deletes the `Videos/Kestrel` folder (takes included), the AppImage and the previous version beside it, or a `~/.local/bin/kestrel` installed by `scripts/install-local.sh`. A package-managed copy is left in place, and the dialog says to remove the `kestrel` package with your package manager.
- Files you saved to folders you chose — capture exports, trim exports, clipboard images, note and settings exports — are not listed; those folders are yours, not Kestrel's.
- Remove stops running features and releases clipboard ownership, shortcut registration, recordings, and other session resources first, then deletes only the chosen paths. Each result is listed, with the path to remove by hand when one fails, and Kestrel quits when the report closes. Cancel changes nothing, nothing asks for root, and symlinks are unlinked rather than followed.
- `kestrel --uninstall-preview` prints the same list without deleting anything, so it works when no window can open. It is not a `--command` ID.

## Idle cost

`bash scripts/idle-measure.sh <kestrel-executable>` starts a private headless Sway session with fresh XDG directories, seeds one `config.toml` per preset, and samples each preset with the window open and closed for 20 seconds: average CPU from `/proc/<pid>/stat`, wakeups per second from the thread context switches, resident memory, and thread count. `--check scripts/idle-baseline.json` compares a run with the recorded baseline and fails a run whose wakeups exceed it by more than 50% plus 5/s (`margins.wakeups_slack`; low-wakeup rows vary by several per second between CI runs) or whose RSS exceeds it by more than 25%. The baseline is recorded on the CI runner, because thread pools and wakeups depend on the machine's core count and on which session services are present; the script starts a private system bus with the logind fake so clipboard history actually runs in the presets that enable it. Refresh the baseline from a CI run's `idle.json` when a change is meant to move it. The feature-rich presets also enable the command bar's window source, so the window-list watch thread is part of the sample; the script checks `diagnostics.dump-state` for the running provider before it samples and fails the run when it is absent.

Measured on a 12th Gen Intel(R) Core(TM) i9-12900HX (24 threads), debug build, headless Sway 1.9 with the pixman renderer, with the same profile before and after the window-watch change. The feature-rich presets run the command bar's window source in both runs. Before, with the window-list worker polling the compositor every 10 ms:

| Preset | Window | CPU % | Wakeups/s | RSS | Threads |
|---|---|---|---|---|---|
| Essentials | open | 1.75 | 14.9 | 407 MiB | 81 |
| Essentials | closed | 0.85 | 14.2 | 408 MiB | 82 |
| Balanced | open | 12.90 | 224.2 | 418 MiB | 89 |
| Balanced | closed | 6.75 | 221.5 | 418 MiB | 88 |
| Everything | open | 13.00 | 224.0 | 418 MiB | 88 |
| Everything | closed | 6.60 | 222.3 | 418 MiB | 89 |

After, with the worker waiting for compositor events and request wakeups:

| Preset | Window | CPU % | Wakeups/s | RSS | Threads |
|---|---|---|---|---|---|
| Essentials | open | 1.85 | 15.7 | 408 MiB | 81 |
| Essentials | closed | 0.85 | 14.0 | 408 MiB | 81 |
| Balanced | open | 11.65 | 24.8 | 417 MiB | 88 |
| Balanced | closed | 5.55 | 21.9 | 417 MiB | 89 |
| Everything | open | 11.75 | 24.8 | 417 MiB | 89 |
| Everything | closed | 5.45 | 22.7 | 418 MiB | 89 |

- The window list adds about one to three wakeups per second instead of roughly two hundred: Balanced and Everything fell from about 222–224 to 22–25 wakeups/s, and the gap over Essentials is now ordinary feature overhead.
- Clipboard history still waits for selection events (`watch=events` in diagnostics), so the earlier drop from about 126–129 to 24–27 wakeups/s in these presets remains in place.
- The tick follows what is running: with the window open and no overlay or job needing a live control, one-second pacing outside live feedback keeps Essentials low.
- Turning features off stops their threads and timers: applying `kestrel --command preset.essentials` to a running Everything window drops its threads and wakeups within 25 seconds.
