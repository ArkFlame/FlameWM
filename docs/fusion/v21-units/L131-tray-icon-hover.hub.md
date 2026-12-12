# L131 tray icon hover shared-hub request

The shell needs typed hover-enter and hover-leave delivery for tray targets, carrying stable target
identity rather than only a reusable slot index. The UI/input owner should provide the event contract
and target identity semantics; tray paging or item replacement must not leave a stale hovered item.

The UI presentation owner should provide a tooltip primitive whose content and visibility can be
updated independently of the panel bar projection. The tray host owns the 400 ms show delay and
cancellation on leave or target change; it must not repaint the bar to show or hide a tooltip.
