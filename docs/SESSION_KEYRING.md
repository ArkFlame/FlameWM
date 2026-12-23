# Session keyring and browser cookies

Chromium's Linux encryption backend can depend on the desktop identity,
browser features and explicit password-store switches. Changing the backend
can make existing cookies unreadable even when profile files remain present.

## FlameWM behavior

FlameWM keeps its own session identity (`XDG_CURRENT_DESKTOP=FlameWM`) and does
not add a KDE or GNOME token session-wide. Chromium iterates the
colon-separated `XDG_CURRENT_DESKTOP` tokens and recognizes a secondary `KDE`
or `GNOME` token, so advertising one changes the default encryption backend of
existing profiles that were created under `FlameWM` (previously `basic_text`
or `gnome-libsecret`). It would also activate desktop-only autostart entries,
portal backends and Qt/GTK platform themes in a session that is not Plasma or
GNOME. A session-wide identity cannot distinguish an existing profile from a
new one, so backend selection belongs to the per-launch guard below.

Recognized Brave, Chrome, Chromium, Microsoft Edge, Vivaldi and Opera desktop
launchers use `flamewm-browser-guard` in a separate process. The shared
per-browser table maps each executable and desktop ID to its own default
user-data directory, while `--user-data-dir` overrides it. Without an explicit
selection, the guard allows a new, unambiguously resolved data directory to
launch. For existing Brave profiles, or when the data directory cannot be
resolved, it pauses the launch until the original backend is explicitly
selected.

For the other Chromium-family browsers, the guard checks directory metadata
and, when it is a regular file inside the resolved profile directory, only the
backend label in `Local State`. That label selects the recorded KWallet
generation or libsecret backend so an existing profile is not silently
switched. A missing wallet service pauses the launch. When no recorded label
is available, the profile is left unchanged instead of newly blocking a
non-Brave launch. The guard never reads cookie databases, keys or wallet
secrets, and it cannot identify the encryption backend from installed daemons
or portal initialization. Installed KWallet or GNOME keyring daemons are
therefore never treated as proof of an existing profile's backend.

A single explicit `--password-store` switch is preserved and wins for every
browser. Ambiguous or repeated switches are refused by the guard. If the
original backend is verified, select it with its original switch, such as
`--password-store=kwallet6`. Alternatively, set
`FLAMEWM_BRAVE_PASSWORD_STORE` to `kwallet5`, `kwallet6`,
`gnome-libsecret`, `basic`, or `none` for unqualified Brave launches.
An explicit switch takes precedence. The selected backend must match the
existing profile. A different selection can make existing cookies unreadable.

Chromium may also use a Secret Portal provider. In Chromium 157 the portal
provider is registered with higher priority than the Freedesktop provider when
enabled. Its encryption feature is disabled by default in that version and
can be enabled by configuration. In that case a password-store switch alone
does not guarantee which provider encrypts new data. Portal initialization
success does not establish the provider used for encryption. Verify the
browser version and feature configuration before changing a working setup.

Helium is left unchanged unless `FLAMEWM_HELIUM_PASSWORD_STORE` explicitly
opts into a KWallet generation. User-owned desktop entries, terminal launches
and external launchers can bypass the guard. Existing browser processes retain
the environment with which they started.

## Unlock and recovery

The display manager's PAM stack must load the KWallet PAM module for automatic
unlock. FlameWM uses its PAM handoff when available. Otherwise, use the normal
KDE unlock prompt or wallet manager. Both X11 and Wayland session wrappers use
the handoff helper.

Preserve profile and wallet backups before troubleshooting. Verify the
original backend before selecting one. Avoid resetting wallets or deleting
profiles during diagnosis. A source change cannot restore already deleted
cookies.

## References

- [Chromium 157 browser provider registration and priorities](https://github.com/chromium/chromium/blob/157.0.8103.79/chrome/browser/browser_process_impl.cc#L1630-L1655)
- [Chromium 157 portal feature defaults](https://github.com/chromium/chromium/blob/157.0.8103.79/chrome/browser/browser_features.cc#L158-L162)
- [Chromium 157 Freedesktop key provider](https://github.com/chromium/chromium/blob/157.0.8103.79/components/os_crypt/async/browser/freedesktop_secret_key_provider.cc)
- [Brave 1.99.57 provider branding patch](https://github.com/brave/brave-core/blob/v1.99.57/patches/components-os_crypt-async-browser-freedesktop_secret_key_provider.h.patch)
- [KWallet PAM integration](https://github.com/KDE/kwallet-pam)
