# apt-intel MCP (developer tooling)

Read-only package intelligence used before changing Debian dependencies. It is
not part of the FlameWM runtime, not a build dependency, and never installs
packages.

- Repository: `/run/media/linsaftw/SDD/GitHub/ArkFlame/apt-intel-mcp` (local revision recorded in its own git log).
- Installed source and launcher: `~/.local/share/apt-intel-mcp/`, executable `~/.local/share/apt-intel-mcp/bin/apt-intel-mcp` (absolute path, stdio).
- Cache: `${XDG_CACHE_HOME:-$HOME/.cache}/apt-intel-mcp/` (signed metadata, digest and UTC timestamp).
- Global config merge: `~/.config/opencode/opencode.jsonc` gains `mcp.servers.apt-intel = { type: "local", command: ["/home/linsaftw/.local/share/apt-intel-mcp/bin/apt-intel-mcp"], disabled: false, codemode: false }`. Timestamped backups live beside the config (`*.bak-apt-intel-*`). The merge is idempotent via `scripts/setup.sh`.
- Tools: `list_releases`, `search_packages`, `package_info`, `compare_packages`, `resolve_dependencies`, `host_apt_diagnostics`, `find_package_files`, `lookup_docs`.
- Trust: official Ubuntu/Debian archives only for package data; signed `InRelease` plus APT checksums; `present` / `virtual` / `source_only` / `absent` / `unknown` are distinct, and stale/offline evidence is labelled.
- Verify: `opencode mcp list` shows `✓ apt-intel connected`; `node scripts/check-matrix.mjs` runs outside OpenCode.
- Uninstall: remove the `apt-intel` entry from `~/.config/opencode/opencode.jsonc` (or restore a timestamped backup), then delete `~/.local/share/apt-intel-mcp/` and the cache directory. No system packages are installed or changed.

The Debian dependency gate in `AGENTS.md` requires an apt-intel query plus
native APT resolution before any dependency or version-constraint change;
`scripts/check-package-matrix` provides the OpenCode-independent native APT
matrix.
