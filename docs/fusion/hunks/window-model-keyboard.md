# Hunk: window-model hot paths (keyboard)

File: crates/flamewm-wm-wayland/src/input/mod.rs (not owned by this task)

Remove the now-unused helper (keyboard.rs matches the Super keysym by code):

```rust
/// Keysym names that are modifier keys themselves.
fn is_super_key(name: &str) -> bool {
    name == "super_l" || name == "super_r"
}
```

Delete it, otherwise rustc emits a dead_code warning. REEMIT NEEDED: none (no TS mirror).
