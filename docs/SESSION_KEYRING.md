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
GNOME. The Brave launcher scopes the Plasma wallet environment to the browser
process when KWallet is installed.

FlameWM launches Brave directly with the scoped wallet environment, so a
missing or stale `flamewm-browser-guard` cannot block that path. Session
compatibility entries for external launchers use the guard in a separate
process. Recognized Chrome, Chromium, Microsoft Edge, Vivaldi and Opera
launchers also use the guard. The shared
per-browser table maps each executable and desktop ID to its own default
user-data directory, while `--user-data-dir` overrides it. Brave receives the
Plasma wallet environment when KWallet is installed. Chromium 157 selects
KWallet from this environment and opens the network wallet using its own
application identity. If no KWallet daemon is installed, Brave starts with the original
environment. The launcher never requires profile metadata or an unlocked wallet
to start the browser. It does not read or modify Brave profile files.
The presence of `ksecretd` alone does not establish that the KWallet D-Bus
compatibility service is installed.

For the other Chromium-family browsers, the guard checks directory metadata
and, when it is a regular file inside the resolved profile directory, only the
backend label in `Local State`. That label selects the recorded KWallet
generation or libsecret backend. If the recorded wallet is unavailable, the
browser starts without an added switch. When no recorded label
is available, the profile is left unchanged instead of newly blocking a
non-Brave launch. The guard never reads cookie databases, keys or wallet
secrets, and it cannot identify the encryption backend from installed daemons
or portal initialization. Installed KWallet or GNOME keyring daemons are
therefore never treated as proof of an existing profile's backend.

A single explicit `--password-store` switch is preserved and wins for every
browser. Ambiguous or repeated switches are forwarded unchanged. If the
original backend is verified, select it with its original switch, such as
`--password-store=kwallet6`. Alternatively, set
`FLAMEWM_BRAVE_PASSWORD_STORE` to `kwallet5`, `kwallet6`,
`gnome-libsecret`, `basic`, or `none` for unqualified Brave launches.
An explicit switch takes precedence. The selected backend must match the
existing profile. A different selection can make existing cookies unreadable.
The Plasma environment selects the desktop default for Brave and cannot prove
which backend encrypted an older profile. Chromium may create a new entry if
the selected wallet lacks its expected entry. Preserve existing wallet and
profile backups and use an explicit verified backend for non-Plasma profiles.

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
- [Plasma session environment](https://github.com/KDE/plasma-workspace/blob/master/startkde/startplasma.cpp)
- [KWallet compatibility service](https://github.com/KDE/kwallet/tree/master/src/runtime/kwalletd)
