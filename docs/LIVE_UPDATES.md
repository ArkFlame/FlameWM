# Updating a running FlameWM session

Run `flamewm update --help` for the available modes. The command runs as the
desktop user and runs package installation through `sudo`, so its password prompt
appears when needed.
It checks for a compatible session before installing and requests a scoped
reload only after installation succeeds.

On Debian or Ubuntu, `flamewm update` refreshes APT metadata and upgrades the
installed FlameWM package from configured repositories. If the version does not
change, no reload is requested. A local package can be installed with
`flamewm update --package /absolute/path/to/flamewm.deb`. Arch users can provide
a local FlameWM package or use their normal system upgrade procedure followed by
`flamewm update --reload-only`.

For development, run `flamewm update --source /path/to/FlameWM`. This builds a
fast-profile development .deb from the current checkout, including local changes.
The package has a `~dev` version and may require approval of a downgrade. Add
`--pull` to fast-forward a clean checkout from its configured upstream first.
Set `FLAMEWM_SOURCE_DIR` to select a checkout by default. Builds use
`$XDG_CACHE_HOME/flamewm/update/cargo` or the supplied absolute `CARGO_TARGET_DIR`.
The build requires the normal development dependencies and Cargo toolchain.
Temporary package outputs are removed after the command exits.

The session keeps its window manager, compositor and application processes.
Only the session-owned desktop and shell are refreshed. Open application windows
remain connected to the existing display server. Changes to the compositor or
window manager take effect at the next login. The first installation of a build
with live reload also requires a new session to start the reload endpoint.
Use `--install-only` for that installation and start a new FlameWM session when
convenient. `--reload-only` retries a reload after an external package upgrade.

Run the command from a terminal in the target FlameWM session. A missing or
incompatible endpoint stops the default workflow before installation. If a
package installs successfully and a subsequent reload fails, the command reports
that distinction. The package manager remains responsible for package repair or
rollback. Avoid changing production browser profiles during session tests.
