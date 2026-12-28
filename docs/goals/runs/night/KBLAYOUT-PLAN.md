# Keyboard layout switching: plan (night run)

Goal: Plasma-style layout switching. Several layouts in a list, `Super+Alt+K` (Plasma's
`Meta+Alt+K`) steps to the next layout, and a tray indicator appears only when more than one
layout is set. Works on the Wayland and X11 sessions.

Reference: `.vendor/kwin/src/keyboard_layout.cpp` (`Meta+Alt+K` next at :47, `Meta+Alt+L` last used
at :55, `SwitchMode` default `Global` at :112), `.vendor/kwin/src/xkb.cpp` (`switchToLayout` at
:1012 sets the locked group with `xkb_state_update_mask` and forwards modifiers),
`.vendor/smithay-master/src/input/keyboard/mod.rs` (`set_layout` :575, `cycle_next_layout` :622,
`cycle_prev_layout` :630, `layout_name` :184, `with_xkb_state` :995, which broadcasts changed
modifiers to the focused client on exit). The vendored smithay is 0.7.0, the same as
`crates/flamewm-wm-wayland/Cargo.toml`.

## 1. What exists today

| Area | Wayland | X11 |
| --- | --- | --- |
| Layout source | One `keyboardLayout` string. `xkb_config` sets `XkbConfig.layout` to one name: `crates/flamewm-wm-wayland/src/input/keyboard.rs:20-25`, installed by `install_seat_keyboard` :146-163 from `state/windows.rs:71-73` | None. The X server's own layout wins (`crates/flamewm-platform/src/settings/product.rs:336-337`). No code in the repo runs `setxkbmap`. |
| Live edit of the setting | Yes. `control/mirror.rs:660-672` re-reads `keyboardLayout` on each sync and calls `apply_keyboard_layout` (`keyboard.rs:41-55`). | No. X11 never reads `keyboardLayout`. |
| Layout switch action | None. | None. |
| Shortcut dispatch | `crates/flamewm-wm-wayland/src/input/shortcuts.rs:229-250` (match arms, `other =>` diagnostic). | `crates/flamewm-wm-x11/src/wm/events.rs:335-395` (match arms). Keycode grabs. |
| Keysym for grabs | smithay | `crates/flamewm-wm-x11/src/wm/keyboard_grab.rs:17-81` caches the keysym table. It is group 0 (the first layout) only. |
| Keymap change | smithay | `MappingNotify` -> `keyboard_mapping_changed` (`keyboard_grab.rs:101-106`) and `crates/flamewm-render-x11/src/app/events/event_loop.rs:382`. A group switch does not emit `MappingNotify`. |
| Tray indicator | Not wired. `crates/flamewm-shell/src/taskbar/status/keyboard.rs` is pure (`layout_label`, `indicator_label`, `next_index`) and declared in `status/mod.rs:4`, with no callers. | Same. |
| Settings UI | Eight segments from `KEYBOARD_LAYOUT_CHOICES` (`crates/flamewm-api/src/settings.rs:629`), written by `flamewm-settings/src/app_impl_3.rs:828` and `actions.rs:475`. One layout only. | Same UI, no effect. |
| Clients and lock | The client keymapper applies the group from `wl_keyboard.modifiers` (`crates/flamewm-ui-wayland/src/keyboard.rs:110-113, 419-423`), and a test covers a second group (:901). The lock uses the compositor's keymap. | Not scouted. |
| Greeter | Reads one `keyboardLayout` from `/var/lib/flamedm/export/lock.toml` (`input/keyboard.rs:84-109`). | Not scouted. |
| Super+Alt+K | Free. No binding in any crate. Super+K is taken at `flamewm-platform/src/shortcuts.rs:408`. | Same. |

Gaps: no multi-layout list in settings, no seat group switch, no action, no X11 group switch, no
indicator feed, no greeter list.

## 2. Decisions

- Policy: global only, as Plasma's default `SwitchMode=Global`. The active layout resets to index 0
  at session start. `Window` and `Desktop` policies are deferred.
- List: at most 4 entries, the X11 keymap group limit (`XKB_n_X11 = 4`, `.vendor/libxkbcommon/src/keymap.h`).
  Entries are `layout[:variant]` and are validated against the fixed `KEYBOARD_LAYOUTS` list before
  xkb sees them, as today. A variant is only checked for its characters. A name xkb lacks makes the
  keymap compile fail, and the seat falls back to the default, as it does now.
- The first entry is also the value of `keyboardLayout`, so existing settings keep working. An unset
  `keyboardLayouts` means one entry from `keyboardLayout`.
- Index 0 should be Latin. X11 grabs use the group 0 keysym, so a non-Latin first layout (ru, ua,
  gr, jp, kr) would break letter shortcuts. Settings should warn when the first entry is not Latin.
- Stepping uses the active group, not the setting. A settings sync must not reapply the setting
  when only the active group changed. Compare the setting text, not the active index
  (`mirror.rs:660-672` compares the layout string today).
- Last-used (`Super+Alt+L`) is deferred. Shortcut registry changes need the Debian gate
  (see section 4) only if X11 adds a dependency.

## 3. Units (disjoint files)

Each unit lists its owned files. Files marked DIRTY have uncommitted changes from other agents
in this worktree (510 modified or untracked files at the time of writing). Those units start only
when their files are clean or the owner agrees.

### U0. Pure layout list (DONE in this run)
- Files: `crates/flamewm-platform/src/keyboard_layouts.rs` (new), `crates/flamewm-platform/src/lib.rs`
  (one line, `pub mod keyboard_layouts;`). Both were clean when touched.
- Interface:
  - `pub const MAX_KEYBOARD_LAYOUTS: usize = 4`
  - `KeyboardLayouts::parse(text: &str) -> KeyboardLayouts` (lenient, never empty)
  - `entries() -> &[KeyboardLayout]`, `next_index(active) -> usize`, `previous_index(active) -> usize`
    (an index past the end is clamped first), `index_of_layout(&str) -> Option<usize>`
  - `xkb_layout() -> String` (`us,de`), `xkb_variant() -> Option<String>` (`,nodeadkeys`, or None)
  - `to_setting_text() -> String` (round-trips through `parse`)
  - `KeyboardLayout::{layout() -> &'static str, variant() -> Option<&str>, to_entry() -> String}`
- Acceptance: 11 unit tests in the file (order, drop rules, dedupe, cap, default fallback, variant
  characters and length, wrap and clamp, xkb alignment, index lookup, round trip). NOT COMPILED OR
  RUN: cargo is not allowed tonight. Run `scripts/check-changed` in a session that may build.
- Size: about 260 lines, one new file.

### U1. Settings key `keyboardLayouts` (DIRTY)
- Files: `crates/flamewm-platform/src/settings/product.rs` (field near :336-338, default near :591),
  `crates/flamewm-platform/src/settings/product_validate.rs`, `crates/flamewm-api/src/settings.rs`
  (the key name only).
- Interface: `effective().keyboard_layouts: String` holds the setting text. Consumers call
  `KeyboardLayouts::parse(&text)`. An unset value falls back to `keyboard_layout`.
- Acceptance: a settings round trip keeps the list; an old file with only `keyboardLayout=fr` gives
  `fr`.
- Size: small, three files.

### U2. Wayland seat group list (DIRTY)
- Files: `crates/flamewm-wm-wayland/src/input/keyboard.rs`, `input/mod.rs` (exports),
  `state/windows.rs:71-73` (startup install), `main.rs:492` (startup layout), `control/mirror.rs:660-672`
  (settings sync).
- Changes:
  - `xkb_config` takes `&str` values and returns `XkbConfig<'a>` built from `layouts.xkb_layout()` and
    `xkb_variant()`. Today `resolved_layout` returns `&'static str`, so an owned list needs the lifetime
    change or a stored `String`.
  - `install_seat_keyboard(seat, &KeyboardLayouts, active, repeat_delay, repeat_rate) -> Result<usize, _>`
    returns the group that is live. A refused keymap falls back to the default layout and returns 0.
  - `pub fn step_layout(state: &mut State, forward: bool) -> Option<usize>`. Use
    `keyboard.with_xkb_state(state, |mut ctx| { ... ctx.set_layout(Layout(next)) ... })`, with
    `next` from `KeyboardLayouts::next_index(ctx.active_layout().0 as usize)`. smithay broadcasts the
    modifiers on exit.
  - Sync compares the setting text, not the active group, so a switch is not undone by an unrelated
    settings edit.
- Acceptance: a unit test on the pure part (group index to next index); the live check is a
  nested-session test after the user-visible steps are done.
- Size: medium, five files.

### U3. Shortcut action (DIRTY)
- Files: `crates/flamewm-api/src/shortcuts.rs` (new `ACTION_KEYBOARD_LAYOUT_NEXT = "KeyboardLayoutNext"`),
  `crates/flamewm-platform/src/shortcuts.rs` (default `Super+Alt+K` in the defaults list near :408,
  `ACTIONS: [&str; 85]` at :96 becomes 86), `crates/flamewm-wm-wayland/src/input/shortcuts.rs`
  (dispatch arm calling `step_layout(self, true)`), `crates/flamewm-wm-x11/src/wm/events.rs` (dispatch
  arm calling U4), `crates/flamewm-settings/src/hotkeys.rs` (a row for the action).
- Acceptance: the default binding is found in the registry test; the chord is not already bound by any
  other default (the registry test covers this).
- Size: small, five files. Keep `ACTIONS` in sync with its length.

### U4. X11 group switch (DIRTY, Cargo.toml DIRTY)
- Files: `crates/flamewm-wm-x11/Cargo.toml` (add the x11rb `xkb` feature, DIRTY),
  new `crates/flamewm-wm-x11/src/wm/keyboard_layout.rs`, `crates/flamewm-wm-x11/src/wm/mod.rs` (one
  `mod` line, DIRTY), `wm/events.rs` (U3 arm).
- Interface: `fn switch_keyboard_layout(&mut self, forward: bool) -> Result<(), ReplyError>`:
  `xkb_get_state` for the current group, then `xkb_latch_lock_state` (or `XkbLockGroup`) to the next group.
- Missing: the X server must have more than one group. Nothing in the repo sets it. Options: run
  `setxkbmap -layout ... -variant ...` at session start when there are two or more layouts, through
  `crates/flamewm-platform/src/subprocess.rs`, or set the XKB names natively. The subprocess option
  needs the Debian gate (AGENTS.md): query `apt-intel` for `x11-xkb-utils` on each supported release
  and architecture, then check the solver. Do not add the dependency without that check.
- Acceptance: needs the X11 session to run. Verify the group number changes with `xkbcomp`/`setxkbmap -query`.
- Size: medium.

### U5. Tray indicator (feed + wiring)
- Files: `crates/flamewm-shell/src/taskbar/status/keyboard.rs` (owned, clean: switch its `next_index`
  and `layout_label` to `flamewm_platform::keyboard_layouts`, removing the duplicate logic),
  and the status surface that already hosts the tray labels (scout: `flamewm-shell/src/tray_host.rs`
  and `taskbar/status/mod.rs`). The feed (layout labels and active index) comes from the Wayland control
  mirror (`control/mirror.rs`, DIRTY) and the X11 state (`flamewm-wm-x11/src/live_settings.rs`, DIRTY).
- Behaviour: hidden when the list has one entry (`indicator_label` already does this); a click sends
  `KeyboardLayoutNext`.
- Acceptance: a screenshot of the taskbar with two layouts (shows the label) and with one (no label).
  Read the PNG before reporting, as the image-review rule requires.
- Size: medium, several files, two backends.

### U6. Settings UI (DIRTY)
- Files: `crates/flamewm-settings/src/app_impl_3.rs:828`, `actions.rs:475`, `view.rs:969`,
  `value_text_tests.rs:739`, `ui_contract.rs:496`, `ui/settings.html`.
- Behaviour: an ordered list of up to 4 layouts (add, remove, move first), a warning when the first
  entry is not Latin, and a read-only row showing the switch shortcut.
- Acceptance: screenshot of the Keyboard page. Read it before reporting.
- Size: medium.

### U7. Greeter and lock (scout first)
- Files: `crates/flamewm-wm-wayland/src/input/keyboard.rs:84-109` (greeter export, same file as U2),
  the writer of `/var/lib/flamedm/export/lock.toml` (not yet located), `crates/flamewm-lock/src/*`
  (X11 lock path not yet read; the Wayland lock already follows the compositor keymap).
- Behaviour: the greeter reads the list, so the login screen types in the same layouts.
- Size: small to medium after scouting.

## 4. Order and gates

1. U0 (done). 2. U1. 3. U2 and U3 (U3 depends on U2's `step_layout`). 4. U5 and U6 (after U1).
5. U4 (after the Debian gate for any new package). 6. U7 (after scouting).

Nothing in this run was built. No cargo, no git writes, no OpenCode. Compile and test
(`scripts/check-changed`) belong to the orchestrator in a session that may build.

## 5. Risks

- X11 grabs match group 0 keysyms. A non-Latin first layout breaks letter shortcuts. The settings
  warning (U6) is the mitigation. Full mitigation would need a Latin-keysym fallback in the grab
  table (Plasma does this).
- The seat's `state.keyboard_layout` records the setting text. U2 must keep that record separate
  from the active group, or a settings edit undoes a switch.
- smithay's `with_xkb_state` closure must not call back into the seat; `step_layout` only uses `ctx`.
- Adding `XkbConfig<'a>` lifetimes touches every caller of `xkb_config`; grep before editing.

## 6. Verification status

- U0: compile-level review of the file (types, lifetimes, `find`/`position`, `String == &str` in tests,
  the `KEYBOARD_LAYOUTS` and `DEFAULT_KEYBOARD_LAYOUT` imports). One self-review pass; one cleanup pass
  (doc line on variant validation, rustfmt-style line joins). Tests have NOT been run.
- All other units are design only, with no edits.
