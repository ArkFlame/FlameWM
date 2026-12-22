# Session keyring and browser cookies

Chromium selects its Linux encryption backend from the desktop identity or an
explicit password-store flag. Changing that backend can make existing cookies
unreadable. A different keyring can cause sessions to disappear even while the
profile files still exist.

## FlameWM behavior

FlameWM keeps its session identity as FlameWM to avoid starting KDE-only
services such as KScreen. For recognized Brave desktop entries, the session
overlay and application catalog use `flamewm-browser-guard` before launching.
Other Chromium browsers retain their normal launch behavior when no password
store switch is present. Explicit KWallet switches are checked, and ambiguous
switches are paused. Brave's setting cannot establish their existing backend.
The guard checks the selected KWallet daemon and existing wallet's open status
without reading secrets or activating a wallet service. The check runs in the
helper process so it cannot block the window manager's event loop.

An explicit `--password-store` or desktop identity is preserved. Explicit
KWallet flags are checked where the launcher can recognize them. An explicit
`FLAMEWM_BRAVE_PASSWORD_STORE=kwallet5|kwallet6` selects that generation.
`basic`, `none`, and `gnome-libsecret` opt out of the automatic KWallet
selection. Use the browser's own flags to select an existing non-KWallet store.

When no explicit Brave generation is selected, the helper pauses the launch
and reports how to select the existing backend. KDE session identity, the
greeter's environment, and a running KWallet cannot establish which key
encrypted a particular profile. Set
`FLAMEWM_BRAVE_PASSWORD_STORE=kwallet5` or `kwallet6` in the session environment
only if that is the profile's existing backend, or use the browser's original
`--password-store` flag in its desktop entry. Generic, malformed, or repeated
password-store flags leave the generation ambiguous. The guard refuses the
launch until the entry specifies a single `kwallet5` or `kwallet6` flag.
Upgrade note: entries using the generic `--password-store=kwallet` or the
separate `--password-store kwallet5` form used to launch and are now refused.
Rewrite them as `--password-store=kwallet5` or `--password-store=kwallet6`.
Explicit `basic`, `gnome`, `gnome-libsecret`, and `none` still launch directly.
A wallet can become unavailable after the check,
and the browser may be denied access during startup. The browser controls its
own fallback behavior.

The display manager's PAM stack must load the KWallet PAM module for automatic
unlock. FlameWM uses the supplied PAM handoff when available and cannot recover
a login password when it is absent. Unlock the existing wallet through the
normal KDE prompt or wallet manager, then retry. See `docs/PACKAGING.md`.
Both the X11 session and the Wayland wrapper use the same handoff helper.
Wayland also prepares the FlameWM-owned browser and MIME overlays before
starting clients. The handoff is attempted after the Wayland socket is ready.

## Limits and recovery

User desktop entries take precedence over system overlays. FlameWM's application
catalog checks recognized desktop IDs even when they invoke wrappers. External
launchers that directly execute a user-owned desktop entry can bypass the
guard. Electron apps and terminal launches can also bypass it. Configure the
original backend explicitly in those applications as needed.

Unqualified non-Brave Chromium launches are unguarded because their original
backend is unknown. To protect one, specify its verified existing KWallet
generation in that browser's desktop command. Explicit non-KWallet choices
remain unchanged.

A source change cannot restore deleted cookies. Do not reset wallets, delete
browser profiles, or change encryption backends to troubleshoot. Keep existing
backups and verify the original backend before trying a disposable test profile.

## References

- https://github.com/ArkFlame/FlameWM/pull/22
- https://github.com/chromium/chromium/blob/main/base/nix/xdg_util.cc
- https://github.com/chromium/chromium/blob/main/components/os_crypt/sync/key_storage_util_linux.cc
- https://github.com/KDE/kwallet-pam
