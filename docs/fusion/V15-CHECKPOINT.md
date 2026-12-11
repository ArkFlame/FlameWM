# V15 overnight checkpoint (2026-12-10)
- Baseline: main 5fb6259c8. WIP branch wip/overnight-v15 local commit 8bdaae3df (82 files, UNBUILT, may not compile).
- PUSH BLOCKER: pre-push hook runs a fmt check; the unbuilt edits have rustfmt diffs (e.g. flamewm-shell/src/app/dock.rs). cargo fmt is banned tonight and the hook is not bypassed. Local commits continue; first build: run cargo fmt, then push.
- CI: ci.yml/arch.yml trigger on main and pull_request only, release.yml on v* tags, so a wip branch push starts no CI.
- Providers: native Claude + OpenCode openai/gpt-6.1-terra (listed healthy). Favourite luna is in cooldown.
- Ban: no cargo/rustc/build/test/package/live session.
- Carry-over: docs/fusion/V14-{HANDOFF,QUEUE,CHECKPOINT}.md. Open: drm/{sync,events,cursor_plane,gpu_select} review (ab7759c6f675fc4c5).
- Tried direct `rustfmt --edition 2024` on changed files: it cascaded through child modules and rewrote ~60 files (explorer alone ~7k lines), so it was reverted (git checkout HEAD -- .). Do NOT run rustfmt by hand; format with `cargo fmt` at the first allowed build, then push.
