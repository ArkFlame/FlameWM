V21-OPEN
# L109-widgets-gpu-sampling

## Ownership
Sole writer: crates/flamewm-desktop/src/widgets/sampling.rs (uncommitted edits exist: re-read, keep them). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
GPU/CPU widget sampling: sample at most once per second, share one read per source across widgets, skip while no widget visible; cache the sysfs file handles instead of reopening.

## Evidence
