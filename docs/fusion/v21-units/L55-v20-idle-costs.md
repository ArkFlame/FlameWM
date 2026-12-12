V21-OPEN
# L55-v20-idle-costs

## Ownership
flamewm-integrations-linux resource_*.rs, resource_emit.rs in both WMs (L30 landed gaps; re-read).

## Mission
Feature-off should do no work except safe recovery; generation changes not every tick; remove repeated allocations on the status path. No default changes, quotas stay off.

## Handoff sections
9 (G05)

## Evidence
