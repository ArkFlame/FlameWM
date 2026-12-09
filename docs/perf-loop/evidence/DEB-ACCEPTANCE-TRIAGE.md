# `.deb` acceptance FAIL triage — no package defect

Date: 2026-12-09. Read-only inspection of `.target/dist/flamewm_0.2.27_amd64.deb`
and `tools/flamewm_deb_acceptance.py`; the tool itself was not executed.

The five recurring FAILs (identical across 0.2.26/0.2.27) are harness/tool limitations
or intentional design. No package repair is warranted:

| Check | Class | Actual package state / harness issue |
| --- | --- | --- |
| `deb_conffiles` | harness stale rule | Control correctly declares PAM plus `/etc/xdg/menus/flamewm-applications.menu` (`scripts/package:261-262`, `docs/PACKAGING.md:64-65`). Tool requires exactly one line. |
| `hardlink_parser` | harness parser | `dpkg-deb` prints `hrwxr-xr-x ... link to ...`; the tool's `CONTENTS_RE` and mode check reject intentional multi-call hardlinks (`scripts/package:142-149`). |
| `no_removed_icon_themes` | intentional | Standard `hicolor` fallback icons ship with a `hicolor-icon-theme` Depends and postinst cache refresh (`scripts/package:166-169`, `packaging/debian/control.in:8`, `postinst:47-51`). Allowlist is stale. |
| `xsession_exec` | intentional | Session desktop uses `Exec=/usr/libexec/flamewm/flamewm-session-wrapper` plus `TryExec=/usr/bin/flamewm-session` (`packaging/flamewm-session.desktop:6-7`). Tool requires the native Exec only. |
| `dpkg_fresh_install` | harness limitation | Unprivileged `dpkg --root` needs `--force-script-chrootless`; adding it would be unsafe because postinst uses absolute paths. Tool should report `NOT_RUN`, not `FAIL`. |

Release verification continues to rely on the binding gates: dpkg field/contents checks,
SHA256SUMS, `apt-get -s install` solver simulation and the non-Cargo gates. This triage
prevents the acceptance tool's stale assertions from being mistaken for regressions.
