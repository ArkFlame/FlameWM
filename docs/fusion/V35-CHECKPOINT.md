# V35 checkpoint (campaign ID, not an app version)
Base: HEAD ec7449d7b, 607 commits ahead of origin/main, nothing pushed (pre-push hook runs cargo fmt + architecture guard, both forbidden in source-only phase). Tree clean apart from two untracked user files. All work SOURCE-REVIEWED / UNBUILT / UNTESTED. Providers: Claude native Explore scouts only.

## Workers (base ec7449d7b)
- S1 lock-screen lifetime/wake scout (inherited from V34, running)
- S2 Extract Here cleanup data-loss (explorer/archiver)
- S3 cross-device move data-loss
- S4 Settings D-Bus UI-thread writes
- S5 Finder scope fs checks + desktop hotplug call graph

## Landed / rejected
(none yet in V35; V34 record in V34-CHECKPOINT.md)
