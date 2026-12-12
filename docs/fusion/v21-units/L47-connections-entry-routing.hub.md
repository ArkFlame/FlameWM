# L47 parent integration contract

L47's allowed path set excludes the centralized shell dispatch, taskbar intent
registry, public status aggregate, and panel projection. To finish a visible
Bluetooth tray entry, the parent must:

1. Route `bluetooth.open` through `ShellRuntime::dispatch_with_interaction` and
   `OpenPopover`, preserving the exact action name as the quick-control name;
   route that name through `ShellLoop::open_quick_control` to
   `QuickControlKind::Network`, `PopupKind::Network`, initial Bluetooth tab,
   and retained `tray-bluetooth` anchor.
2. Add `StatusIntent::Bluetooth` to the public taskbar intent enum if that
   surface dispatch contract uses `StatusIntent`; preserve `network.open`.
3. Expose the Bluetooth status view in the public status aggregate only if a
   caller needs it. Its visibility must be exactly
   `SystemSnapshot.bluetooth.available`; the powered label/state must come from
   `SystemSnapshot.bluetooth.powered`.
4. In `projection/panel.rs`, derive a `TrayState.bluetooth` field only from
   `SystemSnapshot.bluetooth.available` and write the visibility/button state
   for `tray-bluetooth`. Add that action button to both `panel.html` and
   `panel-vertical.html` so `retained_source_rect` can resolve its anchor.
   Unknown/unavailable must hide the entry, never synthesize an enabled state.

The assigned L47 files implement the popup protocol/state/tab behavior and
shared dismissal mapping. This contract is not a claim that panel integration
has landed.
