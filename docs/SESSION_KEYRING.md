# Session keyring and browser cookies

Chromium selects its Linux encryption backend from the desktop identity or an
explicit password-store flag. Changing that backend can make existing cookies
unreadable. A different keyring can cause sessions to disappear even while the
profile files still exist.

## FlameWM behavior

FlameWM keeps its session identity as FlameWM to avoid starting KDE-only
services such as KScreen. For recognized Brave desktop entries, the session overlay and application
catalog use `flamewm-browser-guard` before launching. Other Chromium browsers
retain their normal launch behavior when no password-store switch is present.
In automatic mode, the helper sets the KDE desktop identity for the browser
process only when KWallet is installed. It leaves the password-store selection
to Chromium. Chromium can use its saved backend, activate the KWallet
compatibility service and request a normal unlock prompt. The session itself
remains FlameWM.

Explicit KWallet switches are checked where the launcher can recognize them.
Ambiguous switches are paused. The explicit check runs in a helper process so
it cannot block the window manager's event loop. It reads no secrets and does
not activate a wallet service.

An explicit `--password-store` or desktop identity is preserved. Explicit
KWallet flags are checked where the launcher can recognize them. An explicit
`FLAMEWM_BRAVE_PASSWORD_STORE=kwallet5|kwallet6` selects that generation.
`basic`, `none`, and `gnome-libsecret` opt out of the automatic KWallet
selection. Use the browser's own flags to select an existing non-KWallet store.

When no explicit Brave generation is selected, Chromium receives the KDE
identity if KWallet is installed and chooses its own saved backend. This
follows Chromium's Plasma behavior without guessing the profile's encryption
key. Without KWallet installed the browser keeps its normal environment.
Set `FLAMEWM_BRAVE_PASSWORD_STORE=kwallet5` or `kwallet6` only to select a
specific existing generation. Use the browser's original
`--password-store` flag in its desktop command when applicable.
Generic, malformed, or repeated password-store flags leave the generation
ambiguous and are refused. Rewrite them as `--password-store=kwallet5` or
`--password-store=kwallet6` only when the existing backend is known.
Explicit `basic`, `gnome`, `gnome-libsecret`, and `none` still launch
directly.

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
- https://github.com/chromium/chromium/blob/main/components/os_crypt/async/browser/freedesktop_secret_key_provider.cc
- https://github.com/KDE/kwallet/blob/master/src/runtime/kwalletd/kwalletd.cpp
- https://github.com/KDE/kwallet-pam
