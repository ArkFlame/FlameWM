# j04-todo-sweep
STATUS: PARTIAL

rg TODO|FIXME|XXX|HACK in crates/ and docs/; resolve or delete up to 15 stale ones (superseded code, done work); list the rest with owners in the Result.

Cite a concrete .vendor/ precedent (path + choice) in the Result. Each production fix gets a unit test. No visual change.

## Result
Rows:
- `crates/flamewm-assistant/src/voice_setup.rs:46,56` — `XXX` is part of `mktemp` templates, not a TODO marker; unchanged; no risk.
- `crates/flamewm-platform/src/host/tests.rs:483` — historical task reference in regression-test comment; no evidence it is stale; unchanged; low risk.
- `docs/swarm/wave12/g07-todo-and-ignored-tests.md:11` — recorded sweep result; retained as historical evidence; unchanged; low risk.
- Remaining docs findings: `rg` reported 31 matches, but its returned match detail was truncated to the first result; owners cannot be reliably assigned from available output. Production fixes: none; no tests added.
- `.vendor/kwin-master/src/globalshortcuts.cpp:228` — precedent: keep TODOs scoped to an actionable future change (`TODO(C++20)`); choice here was not to delete unresolved work without evidence it is superseded.

PARTIAL — No production TODO was proven stale, so no production code was changed. Full docs inventory and ownership attribution remain incomplete because search result detail was truncated. All edits in this unit are UNBUILT.
