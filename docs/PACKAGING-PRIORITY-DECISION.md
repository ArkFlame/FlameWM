# Session priority packaging decision (0.2.3)

Decision: no systemd user unit or slice (CPUWeight/IOWeight/Slice) ships in the deb or Arch package for 0.2.3.

- The Wayland compositor already raises its own scheduling priority (nice -10 through rtkit; log line `shell scheduling nice=-10 via rtkit`).
- The Arch package lists elogind as an alternative to systemd, and the session wrapper runs without systemd. A `.slice` would silently do nothing there.
- Revisit when a measured Bay Trail run shows rtkit nice is not enough; the unit would then be an optional `Recommends` drop-in under `/usr/lib/systemd/user/`.
