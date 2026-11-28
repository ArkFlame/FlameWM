# k06-dup-deps-cargo-tree
STATUS: DONE

Read Cargo.lock and list crates present in two versions (grep name lines appearing twice); pick up to 3 where aligning one workspace pin removes the duplicate without code change, edit root Cargo.toml [workspace.dependencies] only if the pinned version already exists in Cargo.lock (do not change Cargo.lock); record evidence.

Cite a concrete .vendor/ precedent (path + choice). Each production fix gets a unit test. No visual change.

## Result
| File:line | Finding | Change | Risk |
| --- | --- | --- | --- |
| `Cargo.lock:128-134,225-250,1544-1560,2546-2575,2911-2928,3703-3735` | Duplicate lock versions include `bitflags` 1.3.2/2.13.1, `calloop` 0.13.0/0.14.4, `hashbrown` 0.15.5/0.17.1, `rustix` 0.38.44/1.1.4, `thiserror` 1.0.69/2.0.21, and `x11rb` 0.13.2/0.14.0, among others. The workspace already pins `calloop` 0.14.4, `rustix` 1.1.4, and `x11rb` 0.14.0 (`Cargo.toml:16,18,25`). The `calloop` 0.13.0 lock entry depends on `rustix` 0.38.44 and `thiserror` 1; 0.14.4 uses `rustix` 1.1.4 and a different dependency set, so changing the direct pin to the older version is not shown to eliminate the transitive duplicate safely or without code changes. No other version alignment is evidenced to meet the brief's conditions. | No production change; no unit test added. No Cargo.lock edit. | Dependency resolution was not run; static evidence cannot prove whether another graph-level change would remove a duplicate. |
| `.vendor/cosmic-epoch/cosmic-files/Cargo.toml:21,23` | Concrete precedent: the Cosmic Files manifest consumes common dependencies with `.workspace = true` (`image`, `log`) rather than locally duplicating their declarations. | Reference only; no production change. | Reference is structural precedent, not evidence that changing any FlameWM pin is safe. |
| `docs/swarm/wave16/k06-dup-deps-cargo-tree.md:2,8-17` | Result record captures the duplicate-version evidence and decision. | Updated task status and result. **UNBUILT** (documentation-only). | No production behavior changed. |

No production edits were justified, so there are no edit rows to mark UNBUILT. No visual change.

PASS — duplicate lock versions and current shared pins were inspected; no pin was changed because the available evidence did not establish a safe alignment that removes a duplicate without code changes. The vendor precedent is recorded above. Cargo/build/tests were not run as prohibited by this task's shared-checkout rules.
