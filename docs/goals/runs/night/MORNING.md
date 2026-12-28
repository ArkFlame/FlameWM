# Morning notes

Nothing on this branch has been compiled or tested. First: `cargo check --workspace`, then tests.

## Riskiest, check first
lock/greeter, archiver (`add` gained `replace`), render-core text cache and fuzz test, gpu lifetimes,
image-core png dependency and hand-edited Cargo.lock (PNG limit 64 MiB may refuse large files),
dm-sessions dependency edge, desktop, chord canonicalization, render-x11 images and scroll.

## Behaviour changes
- `screenshot --full --annotate` on HiDPI Wayland now refuses with a message.
- control-dbus signal client can wait up to 5 s at startup; opener MIME query budget is 500 ms.

## Needs a decision
Lock on sleep default (off); snapped-window blur flicker needs a live scene dump.
