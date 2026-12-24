# Session keyring

Chromium-family and other applications choose their secret-store backend from
the desktop identity they see and from their own settings. Changing that
identity can make existing cookies and saved logins unreadable even when the
profile files remain present.

## FlameWM behavior

FlameWM keeps its own session identity (`XDG_CURRENT_DESKTOP=FlameWM`) and does
not add a KDE or GNOME token session-wide. Session-wide tokens would activate
desktop-only autostart entries, portal backends and Qt/GTK platform themes in a
session that is not Plasma or GNOME.

Every application FlameWM launches gets the same Plasma identity, applied by
`flamewm_session_core::apply_app_identity`: `XDG_CURRENT_DESKTOP=KDE`,
`KDE_FULL_SESSION=true` and `KDE_SESSION_VERSION`. This is the same identity
KDE Plasma gives its applications. It is skipped for FlameWM's own binaries,
when the launch already sets `XDG_CURRENT_DESKTOP`, when no KWallet is
installed, and when `FLAMEWM_WALLET=off`. Applications therefore use the wallet
and cookies they already have. FlameWM does not special-case any application,
does not read or write browser profiles, and does not clear or rewrite cookies.

KWallet is selected from the installed daemon generation (`installed_kwallet_generations`),
not from per-application settings. The PAM KWallet handoff (`finalize_pam_kwallet_login`)
is unchanged. Installed KWallet or GNOME keyring daemons are not proof of an
existing profile's backend. If an application's profile was created under a
different backend, the wallet it expects may not match the one now selected.
Verify the backend the profile was created with before changing the setup, and
keep profile and wallet backups.

Older FlameWM releases wrote per-browser desktop overlays under
`$XDG_CONFIG_HOME/flamewm/session-compat/data/applications/`. The session
removes only overlay files that carry FlameWM's own marker header (or the
pre-marker `Exec=env XDG_CURRENT_DESKTOP=KDE` form) and only for the retired
browser IDs. Regular user files, symlinks, profiles and wallets are never touched.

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
