# L248 shared-hub request

`app/control.rs` resolves `network.connect.<slot>` from
`taskbar::status::network::popover_view(&snapshot.system)`, which returns the first
unfiltered AP rows. The rendered rows instead come from `project_visible_rows` using
`QuickControlSnapshot.network_query` and `network_scroll_offset`. Consequently, after
filtering or scrolling, activating slot N can connect a different AP than the displayed row.

Parent-owned integration requested:

1. Pass the popup's current query and scroll offset to the network row action resolver.
2. Resolve the slot through `project_visible_rows(&snapshot.system, query, scroll_offset)`
   and dispatch the returned stable AP path through the existing revision-fenced action method.
3. Keep slot range validation and preserve connected-AP exclusion. Remove reliance on the
   unfiltered `popover_view.visible_rows` for activation.

Owner source inspected: `crates/flamewm-shell/src/app/control.rs:640-649` and
`crates/flamewm-shell/src/taskbar/status/network.rs:75-129, 241-280`. The control object
currently owns `network_query`; no corresponding control-owned scroll offset was found in
the inspected call path. Parent must source/forward that offset from the canonical popup state
rather than invent a second state owner.
