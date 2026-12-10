# Hotkeys / Shortcuts (Global)

In **Settings → Hotkeys**, add **Stop and Send** and assign a key. It stops
an active Toggle Recording dictation, transcribes and pastes it normally, then
presses Enter after paste. It does not start recordings, submit previous text,
or send Enter for clipboard-only, failed, empty, or already live-pasted results.
It is unbound by default; keep focus in the target field until delivery completes.

This repo is a **Tauri (Rust) backend + React/TS frontend** desktop app.

Hotkeys are “full stack”:

- **Frontend** renders the hotkey UI and persists values into the Tauri Store (`settings.json`).
- **Backend** registers global shortcuts and routes shortcut events into the recording pipeline.

This guide documents:

- Where hotkeys live (TS + Rust)
- How to change defaults safely
- How to add a new hotkey
- Platform gotchas (especially Windows modifier-only keys like Right Alt / AltGr)

---

## Mental model

There are **three shortcut mechanisms**:

1. **Global shortcut plugin** (Windows, macOS, and Linux/X11)

   - Implemented via `tauri-plugin-global-shortcut`.
   - Requires a “real” key (e.g. `F3`, `Ctrl+Space`, media keys, etc).
   - Used by default on macOS, Linux/X11, and for non-modifier keys on Windows.

2. **XDG Global Shortcuts portal** (Linux/Wayland)

   - Implemented in `app/src-tauri/src/shortcuts/wayland.rs` through `ashpd`.
   - Registers with the compositor so a handled shortcut is consumed instead of also reaching the focused native Wayland application.
   - The desktop can request user confirmation and owns the final binding. Changing a binding replaces the portal session because each session permits one bind operation.
   - The Hotkeys page shows the requested key separately from the actual desktop assignment. If the desktop left a shortcut unassigned or used a different key, use **Open desktop shortcut settings**. If the portal cannot open the page, go to the desktop settings manually (on KDE: **System Settings → Keyboard → Shortcuts → Kolboo**). If at least one shortcut was assigned at startup, Kolboo can receive newly assigned shortcuts in the same session. If none were assigned, correct the bindings and reopen Kolboo.

3. **Windows-only modifier-only hotkeys** (Right Alt / AltGr)

   - Implemented via a low-level keyboard hook.
   - File: `app/src-tauri/src/windows_modifier_hotkeys.rs`
   - Forwards events to:
     - `app/src-tauri/src/shortcuts/mod.rs` → `handle_modifier_key_event(...)`
   - This exists because OS-level hotkey APIs (and the Tauri global shortcut plugin) generally
     do **not** support “modifier-only” hotkeys.

A single user hotkey setting may be handled by one of these adapters depending on the platform, desktop session, and key.

---

## Where hotkey settings are stored

Hotkeys are now stored as **cards** in the store (`settings.json`):

- `hotkey_shortcuts`: array of cards
  - `id`: stable ID for the UI
  - `type`: action type (`toggle`, `hold`, `paste_last`, `retry`, `quick_ask_hold`, `quick_ask_toggle`, `show_window`)
  - `hotkey`: `{ modifiers: string[], key: string } | null`

Legacy keys are still written for backwards compatibility (older builds):

- `toggle_hotkey`: start/stop recording
- `hold_hotkey`: push-to-talk style record
- `paste_last_hotkey`: output/paste last transcription
- `retry_hotkey`: retry the last available recording (re-runs STT/LLM and outputs)

### Semantics (important)

- **Missing key** ⇒ treated as “use default”.
- **Explicit `null`** ⇒ treated as “disabled”.
- **Invalid value** ⇒ treated as “use default” (or disabled in some registration paths).

This “null means explicitly disabled” convention is relied on throughout the app.

### Open Kolboo

Add an **Open Kolboo** card in Settings → Shortcuts and choose a binding. This
action is **unset by default**: it never takes an extra global key on upgrade.
On key press it uses the shared main-window show/focus path; key release does
nothing, and it does not start recording. It routes through the existing Windows,
macOS/X11 and Wayland adapters (portal ID `show-window`, description `Open Kolboo`).
Legacy shortcut records without this action remain valid.

The common dispatch and native Linux window path have automated regression tests;
Windows/macOS registration still needs platform smoke testing for new bindings.

---

## Frontend files (TS/React)

### Defaults shown in the UI

- `app/src/lib/hotkeyDefaults.ts`

  - Canonical UI defaults (`DEFAULT_TOGGLE_HOTKEY`, etc).

- `app/src/lib/tauri.ts`
  - Also contains defaults used during settings normalization and “reset to defaults”.
  - Search for:
    - `defaultToggleHotkey`, `defaultHoldHotkey`, `defaultPasteLastHotkey`, `defaultRetryHotkey`

Keep these aligned with backend defaults.

### Hotkey UI

- `app/src/components/HotkeyInput.tsx`

  - Captures key combos via `react-hotkeys-hook`.
  - Also includes the “Special key” dropdown.
  - Note: it temporarily unregisters shortcuts while capturing a new hotkey
    (otherwise global shortcuts can intercept key presses).

  **Special key dropdown note:** the backend shortcut parser is provided by
  `tauri-plugin-global-shortcut` → `global-hotkey`, which only supports a specific set of
  “main key” strings. A few useful examples that *are* supported:

  - `CapsLock`, `NumLock`, `ScrollLock`
  - `PrintScreen`, `Pause`
  - `Insert`, `Delete`, `Home`, `End`, `PageUp`, `PageDown`
  - `F13`–`F24` (for extended keyboards)
  - Media/volume keys like `MediaPlayPause`, `MediaTrackNext`, `MediaTrackPrevious`, `VolumeUp`

  Some requested keys (notably the **Context Menu / Application** key) are **not supported** by the
  current parser, so they cannot be registered as global shortcuts without adding new native handling.

- `app/src/components/settings/HotkeySettings.tsx`
  - Renders shortcut cards, add dropdown, and per-card actions.

### Settings writes + re-register flow

- `app/src/lib/queries.ts`
  - Card mutations call backend commands:
    - `hotkey_shortcut_cards_create`
    - `hotkey_shortcut_cards_update`
    - `hotkey_shortcut_cards_delete`
  - Backend re-registers shortcuts after a card update.

Hotkey capture still temporarily unregisters shortcuts while recording a new key.

---

## Backend files (Rust)

### Hotkey type + defaults

- `app/src-tauri/src/settings.rs`
  - `HotkeyConfig` struct
  - `HotkeyAction` enum
  - `HotkeyShortcutCard` struct
  - Default key constants
  - Default constructors:
    - `HotkeyConfig::default_toggle()`
    - `HotkeyConfig::default_hold()`
    - `HotkeyConfig::default_paste_last()`
    - `HotkeyConfig::default_retry()`

**Platform default:**

- Windows: default toggle is `AltRight` (Right Alt / AltGr)
- Non-Windows: default toggle is `F3`

### Seeding/migrations (first-run + missing keys)

- `app/src-tauri/src/settings/defaults.rs` → `ensure_default_settings(...)`

This runs on startup and seeds **missing** keys into `settings.json` so the UI and backend
agree on what the “effective” settings are.

**Hotkey seeding rule:** hotkeys allow explicit `null` to mean disabled, so seeding should
usually be “only if key is absent”, not “if missing OR null”.

### Global shortcut registration

There are two separate registration paths:

1. Startup registration:

   - `app/src-tauri/src/shortcuts/mod.rs` → `register_initial_shortcuts(...)`

2. Runtime registration (when user changes settings):

    - `app/src-tauri/src/commands/settings.rs` → `register_shortcuts` / `unregister_shortcuts`
    - Reads `hotkey_shortcuts` (cards) and supports multiple cards per action.

Both paths delegate shared registration decisions to:

- `app/src-tauri/src/shortcuts/lifecycle.rs`
  - `register_hotkey_cards(...)`
  - `sync_windows_modifier_hook_flags(...)`
  - `is_windows_hook_handled_hotkey(...)`

Keep provider-like mechanics separate: `shortcuts/lifecycle.rs` decides which cards are registered
through the global-shortcut plugin vs. the Windows hook, while `windows_modifier_hotkeys.rs` remains
the Windows hook Adapter itself.

### Shortcut event handling

- `app/src-tauri/src/shortcuts/mod.rs` → `handle_shortcut_event(...)`

  - Routes shortcut events to toggle/hold/paste actions.

- Windows modifier-only events:
  - `app/src-tauri/src/shortcuts/mod.rs` → `handle_modifier_key_event(...)`

---

## How to change the default toggle hotkey

Checklist:

1. **Frontend defaults**

   - `app/src/lib/hotkeyDefaults.ts`
   - `app/src/lib/tauri.ts`

2. **Backend defaults**

   - `app/src-tauri/src/settings.rs` (`DEFAULT_TOGGLE_KEY` + `default_toggle()`)

3. **Backend startup registration**

   - `app/src-tauri/src/shortcuts/mod.rs` → `register_initial_shortcuts(...)`
   - Shared registration rules live in `app/src-tauri/src/shortcuts/lifecycle.rs`.
   - If the default is **modifier-only** on Windows (e.g. `AltRight`), ensure startup code:
     - does **not** attempt to register it via the global shortcut plugin
     - does **not** fall back to some legacy default key

4. **Docs/UI copy**
   - The setup guide has a fallback “recommended key” hint:
     - `app/src/components/settings/SettingsGuideOverlay.tsx`

---

## How to add a new hotkey (end-to-end)

Example: add a new shortcut action `foo`.

### Frontend

1. Add new action type

   - `app/src/lib/hotkeys.ts` → add to `HotkeyType`
   - `app/src-tauri/src/settings.rs` → add to `HotkeyAction`

2. Add card support

   - Update card label/description in `HotkeySettings.tsx`.
   - Update any defaults/seeding if needed.

3. Update backend card handling

   - `app/src-tauri/src/shortcuts/mod.rs` → handle new action in dispatch.
   - Ensure registration reads cards (already supports duplicates).

4. Update frontend mutations

   - Use card CRUD mutations in `app/src/lib/queries.ts`.
   - Add duplicate validation in `hotkeyMutations.ts` if needed.

5. Update UI

    - Add the new type to the dropdown list in `HotkeySettings.tsx`.

### Backend

1. Add store key seeding (if needed)

   - `app/src-tauri/src/settings/defaults.rs` → `ensure_default_settings`
   - Decide whether the key should seed defaults when absent only, or also when null.

2. Read it during registration

   - `app/src-tauri/src/commands/settings.rs` → `register_shortcuts`
   - Also update startup registration:
     - `app/src-tauri/src/shortcuts/mod.rs` → `register_initial_shortcuts`
   - If the new action changes common registration rules, update
     `app/src-tauri/src/shortcuts/lifecycle.rs` so restart-time and settings-change behavior stay
     aligned.

3. Handle the action

   - Extend `handle_shortcut_event(...)` (and `handle_modifier_key_event(...)` if you want
     modifier-only support on Windows).

---

## Gotchas (these are the ones that bite)

### 1) Windows modifier-only keys (AltRight)

- `AltRight` (Right Alt / AltGr) is handled via the Windows hook.
- Do **not** register it with the global shortcut plugin.

If you attempt to parse/register `AltRight` as a Tauri shortcut:

- parsing will fail, and
- if your code “falls back” to a legacy default (like `F3`), you can accidentally register
  **two** working hotkeys.

This exact scenario caused the bug:

> “Right Alt is my toggle recording hotkey, but F3 also toggles recording.”

Fix strategy:

- treat modifier-only hotkeys as **hook-handled** and do not fall back.

#### AltGr / Right Alt reliability notes

On Windows, the physical Right Alt key may come through to the low-level hook as:

- `VK_RMENU` (most common), or
- `VK_MENU` (generic Alt) **with** `LLKHF_EXTENDED` set (right-side Alt).

Some keyboard/input stacks (OEM utilities, RDP/VMs, certain remappers) are more likely to
emit the second form, which historically made `AltRight` appear “dead” on some machines.

Also: on many non-US layouts, Right Alt behaves as **AltGr** (often synthesized as
`Ctrl+Alt` internally). That can be:

- great for typing special characters, but
- awkward as a global “toggle recording” hotkey.

To reduce false positives while typing, the Windows hook suppresses **release-triggered**
actions (toggle/retry/paste/Quick Ask toggle) if it detects any non-modifier key pressed
while Right Alt is held.

#### How to debug in a packaged (release) build

Release builds on Windows typically don’t have a visible console, so `RUST_LOG` output isn’t
easy for end users to collect.

Instead, enable the in-app hotkey diagnostics:

- Set `hotkey_debug_enabled = true` in `settings.json`, or
- Open **Logs**, expand **System events** below the request list, and enable **Hotkey debug**.

Then reproduce the issue and copy the events from **System events**. Hotkey debug
turns off when you leave Logs.
You should see entries like:

- `Hotkey debug: RightAlt down/up`
- details containing `vk`, `scan`, `flags`, `extended`, `injected`, and whether the event was
  suppressed due to AltGr-style typing.

### 2) Startup registration vs runtime registration

There are two different registration entrypoints (startup vs runtime). They share common lifecycle
helpers, but you still need to think about both call sites when changing hotkeys.

- Startup: `shortcuts/mod.rs::register_initial_shortcuts`
- Runtime: `commands/settings.rs::register_shortcuts`
- Shared lifecycle decisions: `shortcuts/lifecycle.rs`

If only one is updated, you can get different behavior after restart vs after changing settings.

### 3) `null` is meaningful

Many settings use `null` to mean “explicitly disabled”.

For hotkeys, **do not** seed defaults when the store value is `null` (unless you intend to
remove the ability to disable the hotkey).

### 4) Hotkey capture must temporarily unregister shortcuts

The hotkey capture UI intentionally unregisters shortcuts during capture:

- `HotkeyInput.tsx` calls `tauriAPI.unregisterShortcuts()` when capture begins.

If you add another capture surface, keep this behavior, otherwise the global shortcut handler
may intercept the keystrokes you’re trying to record.

---

## Quick troubleshooting

- “My shortcut still triggers the old key too”

  - Check `register_initial_shortcuts` for a fallback or double registration.
  - Check runtime registration in `commands/settings.rs`.
  - Make sure the UI calls unregister/register after updates.

- “Right Alt doesn’t work on Windows”

  - Confirm `windows_modifier_hotkeys::init(...)` is called at startup.
  - Confirm the store key is exactly `{ modifiers: [], key: "AltRight" }`.

- “HotKey already registered” errors
  - Shortcut registration is serialized via a mutex:
    - `app/src-tauri/src/shortcuts_lock.rs`
  - Ensure you are not registering multiple times concurrently.
