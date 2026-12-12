# L91 hub requests

Shared-path changes requested by `L91-start-hover-ghost-audit` (owner: parent). Each block is
self-contained; apply only after the cited evidence is re-read.

## A. `crates/flamewm-shell/src/async_projection/start_view.rs` — painted window starts one row above the slot mapping at max scroll

In `project_app_window`, replace the hardcoded `320` viewport:

```rust
    let (first, last) = flamewm_shell_core::status::visible_window(
        rows.len(),
        START_APP_ROW_HEIGHT,
        START_APP_SLOT_COUNT as u32 * START_APP_ROW_HEIGHT,
        scroll_px,
    );
```

Evidence: `projection::start_scroll_max` is `rows - START_APP_SLOT_COUNT`
(`crates/flamewm-shell/src/projection/start.rs:516`) and both Start surfaces size the app area to
at most `START_APP_SLOT_COUNT * START_APP_ROW_HEIGHT` = 288 px
(`async_projection/start_view.rs:359-363` and `403-408`). `VirtualListModel::visible_range`
(`crates/flamewm-ui-core/src/virtual_list.rs:31-41`) divides the *clamped* pixel offset by the row
height and reports `ceil(320/36) = 9` visible rows. At the last scroll step the clamped offset is
`36N - 320`, so `first = N - 9` while `start_index_for_slot` (`app/start_view.rs`) uses
`scroll = N - 8`: the final row is never painted, and hovering slot 8 paints row `N - 2` while
launching row `N - 1`. With 288 the clamped offset equals `36 * scroll` and `first == scroll`
for every legal offset.

## B. Single hover fill; keyboard-only ring

### B1. `crates/flamewm-shell-core/src/selection.rs` (additive)

```rust
impl Highlight {
    /// Row index this highlight points at.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Keyboard(index) | Self::Hover(index) => index,
        }
    }

    /// Whether the keyboard owns this highlight, i.e. it deserves a focus ring.
    #[must_use]
    pub const fn is_keyboard(self) -> bool {
        matches!(self, Self::Keyboard(_))
    }
}
```

### B2. `crates/flamewm-shell/src/app.rs`

```rust
    /// Painted Start row and the input that owns it; `None` when nothing is painted.
    pub(crate) start_highlight: Option<flamewm_shell_core::selection::Highlight>,
```

Constructor stays `start_highlight: None`.

### B3. `crates/flamewm-shell/src/async_projection/start_view.rs`

`project_start_highlight` takes the owner instead of the index and paints one fill, plus a ring
only for the keyboard:

```rust
pub fn project_start_highlight(
    document: &mut impl UiDocumentAccess,
    highlighted: Option<Highlight>,
) -> Result<(), String> {
    let accent = crate::projection::task_accent();
    let mut slot_id = String::with_capacity("start-app-slot-".len() + 2);
    for index in 0..START_APP_SLOT_COUNT {
        let owner = highlighted.filter(|highlight| highlight.index() == index);
        let color = if owner.is_some() {
            UiColor { a: 0x38, ..accent }
        } else {
            UiColor { a: 0, ..accent }
        };
        slot_id.clear();
        let _ = write!(&mut slot_id, "start-app-slot-{}", index + 1);
        document.background(&slot_id, color)?;
        if owner.is_some_and(Highlight::is_keyboard) {
            document.border(&slot_id, UiColor { a: 0x80, ..accent })?;
        } else {
            document.border_clear(&slot_id)?;
        }
    }
    Ok(())
}
```

`project_start_highlight_delta`:

```rust
pub fn project_start_highlight_delta(
    document: &mut impl UiDocumentAccess,
    previous: Option<Highlight>,
    next: Option<Highlight>,
) -> Result<(), String> {
    if previous == next {
        return Ok(());
    }
    if previous.is_none() {
        return project_start_highlight(document, next);
    }
    let accent = crate::projection::task_accent();
    let mut slot_id = String::with_capacity("start-app-slot-".len() + 2);
    for owner in [previous, next].into_iter().flatten() {
        slot_id.clear();
        let _ = write!(&mut slot_id, "start-app-slot-{}", owner.index() + 1);
        let selected = Some(owner) == next;
        let color = if selected {
            UiColor { a: 0x38, ..accent }
        } else {
            UiColor { a: 0, ..accent }
        };
        document.background(&slot_id, color)?;
        if selected && owner.is_keyboard() {
            document.border(&slot_id, UiColor { a: 0x80, ..accent })?;
        } else {
            document.border_clear(&slot_id)?;
        }
    }
    Ok(())
}
```

Note `previous != next` here, so a `Hover(3) -> Keyboard(3)` transition still clears and repaints
the same slot. Import `Highlight` from `flamewm_shell_core::selection` in this module.

### B4. `crates/flamewm-shell/src/app/start_view.rs` (owned by L91; apply together with B)

`project_start_selection` keeps the owner instead of the bare index:

```rust
        let highlight = self
            .start_selection
            .highlight()
            .filter(|highlight| highlight.index() < visible_count);
        // The row list shrank under the cursor: drop the stale cursor too, so the next arrow key
        // starts from the top and Enter falls back to the default row instead of a missing one.
        if highlight.is_none() && self.start_selection.highlighted().is_some() {
            self.start_selection.reset();
        }
        let previous = self.start_highlight;
```

`previous_on_new` and the two delta calls pass `Option<Highlight>` unchanged (`previous`,
`None`, `highlight`), and the tail stores `self.start_highlight = highlight;`.

### B5. Category fill: no outline

`project_open_category_fill` (`async_projection/start_view.rs`) and the category loop in
`projection/start.rs` (`selected` branch) keep the `background`, drop the `border`/`border_clear`
pair. One fill owner for the persistent open category; the app-row ring above is the only
keyboard outline.

## C. `crates/flamewm-shell/src/app/settings.rs` — full Start reprojection rebinds rows under a live highlight

```rust
        if full_reprojection && self.start_open {
            // Favorites and the application set can reorder or remove rows under a live
            // hover/keyboard highlight; the slot would then point at a different app.
            self.start_selection.reset();
            self.project_start(runtime)?;
        }
```

Evidence: this path runs after `start_model.set_favorites(...)` and
`leave_empty_favorites_category()` (`app/settings.rs:77-81`); `project_start` rebinds slots
without resetting the selection, and the highlight pass only clears the slot it still owns.
