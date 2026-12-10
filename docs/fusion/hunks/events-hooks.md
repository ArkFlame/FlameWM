# Hunk: `presented_on_vblank` takes `Option<u32>` sequence (not yet applied)

File owner: `crates/flamewm-wm-wayland/src/drm/mod.rs` (another agent). Recorded, not applied.
Required because `presentation_scale::presented_on_vblank` changed its last parameter from `u32`
to `Option<u32>`. Until this hunk lands the drm feature build fails at this call site.

Why: when a flip completes without a vblank event, `vblank` is `None`. The old code passed a
forged sequence `0` and the vblank flags. The new code reports the last extended sequence with no
flags.

In `on_vblank`, `VblankDisposition::Presented` arm, replace:

```rust
                    let sequence = vblank.map_or(0, |m| m.sequence);
```

with:

```rust
                    let sequence = vblank.map(|m| m.sequence);
```

No other change in `mod.rs`. The call `presentation_scale::presented_on_vblank(feedback, &self.surfaces[index].output, time, sequence)` keeps its shape.
