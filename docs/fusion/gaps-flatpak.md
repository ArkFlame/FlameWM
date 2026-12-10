# Flatpak interoperability gaps

Scope: what FlameWM needs so Flatpak apps install, launch, show icons, use portals and run sandboxed
under the compositor. Evidence date 2026-12-10.

## Local material found

- No Flatpak installation on this machine: `/var/lib/flatpak/exports` and
  `~/.local/share/flatpak/exports` do not exist, and `fd` for flatpak/flathub under `/usr/share`,
  `/var/lib`, `~/.local/share`, `.vendor` returned nothing.
- No network, so no Flathub or apt-intel query was made.
- Reference for the sandbox gate: `.vendor/sway/sway/server.c` (`filter_global`, privileged list) and
  `.vendor/cosmic-epoch/cosmic-comp/src/state.rs` (`client_has_no_security_context`, sandbox engine).
- Smithay has `wayland/security_context` (`third_party/smithay/src/wayland/security_context/mod.rs`).
- `docs/REVIEW_COSMIC_COMP_2026-11-07.md` lists `wp_security_context` as a gap (item 6), with a
  path (`wayland/handlers/security_context.rs`) that does not exist in the current tree.

## Gap list

| # | Area | State | Action |
| --- | --- | --- | --- |
| 1 | Portal registration | `packaging/xdg-desktop-portal/flamewm.portal` advertises `Screenshot` only; `flamewm-portals.conf` routes `default=gtk`, OpenURI/FileChooser `kde;gtk`. Flatpak apps use the same frontend, so Screenshot is the only FlameWM portal. | None needed for Flatpak itself. Adding ScreenCast is refused by the routing check (consent source missing). |
| 2 | Document portal | `org.freedesktop.portal.Documents` is provided by the host `xdg-document-portal`, not FlameWM. Sandboxed file paths appear as `/run/user/$UID/doc/...`. | Confirm FlameWM's opener and file pickers accept those paths (plain FS paths). Not verified. |
| 3 | App id / desktop file | Exports discovery added in `crates/flamewm-applications/src/app_catalog.rs` (`flatpak_export_application_dirs`). Desktop files are `<app-id>.desktop`. | Verify window `app_id` (set by Flatpak clients to the app id) maps to the desktop id in `WindowApplicationIdentity`. |
| 4 | Icons | Export roots not searched by the icon resolver. | Hunk in `docs/fusion/hunks/flatpak-icon-exports.md` (owner has uncommitted edits in `flamewm-integrations-linux`). |
| 5 | Launch environment | Session sets `XDG_DATA_DIRS` in `flamewm-session-core` (`lib.rs` near line 624, default `/usr/local/share:/usr/share` in `appearance.rs`). Flatpak exports are not in it, so apps spawned by the session cannot see them unless the catalog adds them (done for the catalog only). | Add the two export roots to the session data dirs, or rely on the catalog. Owner decision. |
| 6 | Sandboxed clipboard and DnD | `wl_data_device` is not privileged, so sandboxed clients keep clipboard and DnD. Data-control globals are hidden by the policy. Compositor-side clipboard manager behaviour for sandboxed clients is unverified. | Test copy and drag from a Flatpak app. |
| 7 | `wp_security_context_v1` | Not wired. Policy module added: `crates/flamewm-wm-wayland/src/protocols/security_context.rs` (privileged list, `may_see_global`, app-id validation, desktop id). Wiring hunk in `docs/fusion/hunks/flatpak-security-context-wiring.md`. | Owner applies the hunk: listener source, `delegate_security_context!`, `ClientState.kind`, `can_view` on privileged globals. |
| 8 | Privileged global filter | Smithay globals for layer shell, session lock, screencopy, output power, foreign toplevel are created without a visibility filter. | Covered by hunk item 4. |
| 9 | Flatpak app-id validation | Rules in the policy module (3+ dot elements, element charset, 255 bytes) are from memory of flatpak's name checks, not from a source in the tree. | Verify against flatpak source before shipping. |
| 10 | Dependencies | No Debian or Arch runtime dependency was added. The Debian dependency gate was not triggered. | None. |

## Verification state

- Compile and test: NOT run (worker rule: no cargo). Pending for the owner:
  `cargo test -p flamewm-applications flatpak_export` and `cargo test -p flamewm-wm-wayland security_context`.
- Runtime: NOT run. No Flatpak app, no sandbox listener, no portal session. The decisive check is a
  real Flatpak client (for example `flatpak run org.gnome.Calculator`) connecting through a
  security-context listener and failing to bind `zwlr_layer_shell_v1`.
