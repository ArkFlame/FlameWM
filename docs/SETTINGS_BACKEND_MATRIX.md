# Settings backend matrix

The settings UI (`ui/settings.html`) writes 113 setting keys, and three more
keys are written by actions (`startAnimation`, `windowOpenAnimation`,
`windowCloseAnimation`). The source of truth for which backend reads each key is
`crates/flamewm-platform/src/settings/backend_matrix_tests.rs` (the `MATRIX`
table). This page explains the rule and the exceptions.

## Backend letters

| Letter | Backend                                  |
|--------|------------------------------------------|
| W      | `flamewm-wm-wayland` (compositor)        |
| X      | `flamewm-wm` / `flamewm-wm-x11` (X11)    |
| S      | `flamewm-shell` (shell, Wayland session) |
| L      | `flamewm-lock` (lock screen, Wayland session) |
| D      | `flamewm-desktop` (desktop, Wayland session) |

## Rule

A key is **served on the Wayland session** when it has a `W`, `S`, `L` or `D`
consumer. The shell, lock and desktop processes run beside the compositor on the
same session, so they count. Shared crates (`flamewm-api`, `flamewm-ui-core`)
count through the shell or desktop code that reads them. For example,
`dock.surface*` goes through the shared mapping in `flamewm-api/settings_groups.rs`,
which the shell reads.

A key with no Wayland-session consumer must be listed in `EXCEPTIONS` with a
reason. The test `keys_without_a_wayland_consumer_are_exactly_the_exceptions`
fails if the list and the table disagree in either direction.

## Exceptions

| Key                      | Backend | Reason |
|--------------------------|---------|--------|
| `windowCloseAnimation`   | X11     | Applied by `flamewm-wm-x11` `animation.rs`. The Wayland close transition is not implemented yet (settings units 2-4). |
| `automount`              | X11     | The removable mount worker starts in `flamewm-wm-x11`'s `LinuxIntegrationRuntime`; the Wayland runtime does not start it. |

## Tests

The tests in `backend_matrix_tests.rs` check that:

- every `data-setting` key in `ui/settings.html` (split on whitespace, because
  one attribute can hold several keys) has a matrix row;
- every matrix row is an HTML key or an action key, and every action key has a row;
- every row is unique and appears in `settings/stable.rs`;
- the keys with no Wayland-session consumer are exactly the `EXCEPTIONS`;
- the title text keys (`fontBold`, `fontFamily`, `fontSizeOffset`,
  `textScalePercent`, `textShadow`) are read by `flamewm-wm-wayland`.

## Updating the matrix

When a setting gains or loses a consumer, edit its row in `MATRIX`. If it stops
being served on Wayland, add it to `EXCEPTIONS` with a reason. If a new key is
added to `ui/settings.html`, add its row in the same change, or the first test
fails.

The rows were checked with `rg` and by reading the consumer files. They have not
been run, because the project's build and test steps were not run for this
change. Run `cargo test -p flamewm-platform backend_matrix` to confirm them.
