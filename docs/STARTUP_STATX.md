# Startup statx breakdown (measured, release flamewm under Xvfb :96, strace -f -e trace=statx, 6 s)

Total statx: 3910 (matches the 3912 in wave12 g06). Steady idle afterwards: 0.8 statx/s (scripts/measure-idle).

| Prefix | statx calls |
| --- | --- |
| /usr/share/icons/* (about 12 themes, 109-149 each) | 1468 |
| ~/.local/bin (each entry stat'ed about 6 times) | 114 |
| ~/.local/share (themes, applications, icons) | 406 |

Errors: 154 ENOENT. Hot repeat example: ~/.local/bin/zed, undervolt, uipro, python3.13 statted 6 times each.

Next fixes: (1) stat each PATH entry once per startup (one owner), (2) do not index every installed icon theme at startup, only the active theme plus its Inherits chain plus hicolor.
