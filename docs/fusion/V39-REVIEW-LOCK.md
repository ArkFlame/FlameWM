# V39 review: lock-path panic reachability and unlock safety

Review only (no build, no tests). Evidence is by file and line as read.

## Q1 Panic reachability on the dead-locker path

| Site | Verdict | Evidence | Risk |
| --- | --- | --- | --- |
| `drm/init.rs:516` `ACTIVE_WAIT.checked_sub(elapsed).unwrap()` | unreachable | Guarded by `drm/init.rs:513` (`elapsed >= ACTIVE_WAIT` returns `GiveUp`), so the `else` branch only sees `elapsed < ACTIVE_WAIT`; `elapsed` is `started.elapsed()` (`drm/init.rs:523`, `drm/init.rs:527`), monotonic and never decreasing | none: `checked_sub` cannot be `None` here |
| `drm/init.rs:1208` `.checked_sub(...).unwrap()` | unreachable in production | Inside `#[cfg(test)] mod sleep_hold_tests` (`drm/init.rs:1190`-`drm/init.rs:1230`) | test-only; not in the shipped binary |
| `drm/init.rs:1226` `.checked_sub(...).unwrap()` | unreachable in production | Same test module (`drm/init.rs:1222`-`drm/init.rs:1229`) | test-only |
| `drm/init.rs:1433` `ACTIVE_WAIT.checked_sub(10ms).unwrap()` | unreachable in production | Inside `#[cfg(test)] mod active_wait_tests` (`drm/init.rs:1396`-`drm/init.rs:1447`) | test-only |

Whole-file search: these four are the only `unwrap()` in `drm/init.rs`. The dead-locker/relaunch tick itself has none: `poll_lock_relaunch` (`drm/init.rs:1106`-`drm/init.rs:1153`) and `lock_poll_decision` (`drm/init.rs:997`-`drm/init.rs:1014`) contain no panicking arithmetic, and `relaunch_allowed` uses `saturating_duration_since` (`session_lock.rs:820`). The only addition on that path, `r.history.len() + 1` (`drm/init.rs:1138`), formats a log line and cannot overflow realistically.

## Q2 Unlock safety: every write to `session_locked`

| Write | Verdict | Evidence | Risk |
| --- | --- | --- | --- |
| `true` via `enter_lock` | only the protocol lock handler | `session_lock.rs:527`, sole caller `session_lock.rs:280` inside `SessionLockHandler::lock` (`session_lock.rs:212`) | none |
| `false` | only the protocol unlock handler | `session_lock.rs:323` inside `SessionLockHandler::unlock` (`session_lock.rs:322`) | none |
| initial `false` | process start only | `state/mod.rs:997` | a re-exec (`drm/init.rs:558`) starts a fresh `State`, i.e. an unlocked one; reachable only during init, before any lock can be held |

`prune_dead_locks` (`session_lock.rs:849`-`session_lock.rs:882`) touches only `lock_cover` and `locked_outputs`; it never clears `session_locked`, which is why a dead locker leaves `Screen::Blank` (`session_lock.rs:556`, `render/mod.rs:2307`). The relaunch tick only reads it (`drm/init.rs:1128`, `drm/init.rs:1147`), and `lock_poll_decision` returns `Stop` on unlock without writing it (`drm/init.rs:1003`). Exit paths `finish`/`quiesce` (`drm/init.rs:475`-`drm/init.rs:483`) and the legacy re-exec (`drm/init.rs:541`-`drm/init.rs:559`) do not write it either.

Residual risk: the release profile is `panic = "abort"` (noted at `session_lock.rs:203`), so a panic anywhere in the compositor while locked ends the process and the lock with it; likewise an operator `SIGKILL`. That is session loss, not a silent clear of the flag while the process lives.

## Q3 Shortcut gating while locked

| Path | Verdict | Evidence | Risk |
| --- | --- | --- | --- |
| Keyboard shortcuts | gated before dispatch | `input/keyboard.rs:520` returns early when `!shortcuts_active`, and `dispatch_action` has exactly one caller, `input/keyboard.rs:672`, past that gate | none: `ACTION_SESSION_LOCK` (`input/shortcuts.rs:185`) is therefore also inert while locked |
| `shortcuts_active` | pure negation of the lock | `session_lock.rs:564` | none |
| Pointer reach into windows | gated | `input/pointer.rs:1164`, `input/pointer.rs:1490`, `input/pointer.rs:1721` via `windows_reachable` (`session_lock.rs:577`) | none |
| Popup grabs | gated | `handlers.rs:1154` via `popup_grab_allowed` (`session_lock.rs:571`) | none |
| Control port `SessionAction::Lock` | not a shortcut, but can spawn while locked | `control/ports.rs:367`-`control/ports.rs:383` | a second locker is refused by Smithay and exits `FAILURE` (`flamewm-lock/src/wayland.rs:872`-`flamewm-lock/src/wayland.rs:874`); that launch is untracked (`control/ports.rs:374`-`control/ports.rs:378`), so it is not relaunched if it dies |

## Q4 `flamewm-lock` unlock ordering

| Step | Verdict | Evidence | Risk |
| --- | --- | --- | --- |
| Request order | correct | `release_lock` sends `unlock_and_destroy` (`flamewm-lock/src/wayland.rs:1093`-`flamewm-lock/src/wayland.rs:1100`), then `flush` (`flamewm-lock/src/wayland.rs:857`), then `queue.roundtrip` (`flamewm-lock/src/wayland.rs:867`) | the protocol has no unlock ack, so the roundtrip is the only way to learn the compositor processed it (documented `flamewm-lock/src/wayland.rs:860`-`flamewm-lock/src/wayland.rs:866`) |
| Success exit | only after acknowledgement | `Ok(())` at `flamewm-lock/src/wayland.rs:870`; exit code 0 only for `Ok` (`flamewm-lock/src/main.rs:257`-`flamewm-lock/src/main.rs:258`) | none |
| Acknowledgement error | fails, never claims success | `flamewm-lock/src/wayland.rs:869` -> `LockError::Protocol` -> recorded (`flamewm-lock/src/wayland.rs:804`-`flamewm-lock/src/wayland.rs:809`) -> `ExitCode::FAILURE` (`flamewm-lock/src/main.rs:259`-`flamewm-lock/src/main.rs:261`) | if the compositor or socket dies during the roundtrip the client reports FAILURE even though it is arguably no longer locked: the safe direction |
| Local flag before ack | optimistic | `self.locked = false` and `self.lock.take()` at `flamewm-lock/src/wayland.rs:1096`-`flamewm-lock/src/wayland.rs:1099` | a `Finished` event arriving after this is never observed, but a refused unlock surfaces through the roundtrip instead |
| Non-unlock error paths | leave the compositor locked | no `Drop` impl for the lock object in `flamewm-lock/src/wayland.rs`; the client exits without `unlock_and_destroy` | this is exactly the dead-locker path handled by `prune_dead_locks` and the blank cover (`session_lock.rs:846`-`session_lock.rs:848`) |

No error path was found that leaves the client believing it unlocked: every non-`Ok` return exits non-zero.

## Verdicts

1. Dead-locker/relaunch panic reachability: none. Three of the four `unwrap()` sites are test-only, the fourth is guarded by an earlier range check.
2. Unlock safety: `session_locked` is cleared only by `SessionLockHandler::unlock`; prune, relaunch and exit paths do not clear it.
3. Shortcut gating: nothing but the lock client's own keys acts while locked; all shortcuts, including the lock shortcut, are inert.
4. Lock-client unlock: ordered correctly; acknowledgement failure is reported as failure.
