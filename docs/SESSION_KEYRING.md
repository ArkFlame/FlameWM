# Session keyring and browser cookies

Chromium's Linux encryption backend may depend on the desktop identity, an
explicit password-store switch, or a remembered backend in Local State.
Changing the backend can make existing cookies unreadable even when the
profile files remain present.

## FlameWM behavior

FlameWM keeps its own session identity. Its recognized Brave launchers use
`flamewm-browser-guard` in a separate process. For a known stable Brave
profile whose Local State records `kwallet5` or `kwallet6`, the guard
sets the KDE identity for the browser process only, after checking that the
corresponding daemon is installed. Chromium can then activate the service
and show its own unlock prompt. The guard never reads wallet secrets or
cookie databases.

A recorded libsecret backend keeps the original desktop identity and selects
that recorded password store explicitly. A new
profile whose directory does not exist can start normally. An existing
profile with an absent or unreadable backend label, an unrecognized wrapper,
or an unknown channel is paused until the original backend is selected.
Older profiles often have no backend label. Portal initialization metadata
does not establish which key encrypted the cookies.

An explicit `--password-store` switch and desktop identity are preserved.
Ambiguous or repeated switches are refused by the guard. If the existing
profile's backend is known, use its original switch, such as
`--password-store=kwallet6`. Alternatively, set
`FLAMEWM_BRAVE_PASSWORD_STORE=kwallet5`, `kwallet6`, `gnome-libsecret`,
`basic`, or `none` to explicitly select that store for unqualified Brave
launches. The equivalent
`FLAMEWM_HELIUM_PASSWORD_STORE` setting opts Helium in. A selected
backend must match the existing profile. Selecting a different backend can
make existing cookies unreadable.

Other Chromium browsers keep their normal behavior unless a desktop command
explicitly selects KWallet. User-owned desktop entries, terminal launches,
and external launchers can bypass the guard. Existing running browser
processes retain the environment with which they started.

## Unlock and recovery

The display manager's PAM stack must load the KWallet PAM module for
automatic unlock. FlameWM uses its PAM handoff when available. Otherwise,
unlock through the normal KDE prompt or wallet manager. Both X11 and Wayland
session wrappers use the handoff helper.

A missing backend label cannot establish whether a profile uses KWallet.
Verify the original backend before selecting one. Preserve profile and wallet
backups. Avoid resetting wallets or deleting profiles during diagnosis.
A source change cannot restore already deleted cookies.

## References

- https://github.com/chromium/chromium/blob/main/components/os_crypt/async/browser/freedesktop_secret_key_provider.cc
- https://github.com/chromium/chromium/blob/main/base/nix/xdg_util.cc
- https://github.com/brave/brave-core/blob/master/chromium_src/chrome/common/chrome_paths_linux.cc
- https://github.com/KDE/kwallet/blob/master/src/runtime/kwalletd/kwalletd.cpp
- https://github.com/KDE/kwallet-pam
