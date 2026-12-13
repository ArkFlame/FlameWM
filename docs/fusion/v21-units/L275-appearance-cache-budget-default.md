V21-DONE
# L167b appearance cache budget default

## Ownership
May edit the appearance settings default for the cache budget (find with rg -n "appearance" crates/flamewm-settings/src and crates/flamewm-integrations-linux/src/resource_*). Re-read before each edit; Edit only, never Write/delete an existing source file; a called fn MUST exist: grep first.

## Mission
The cache budget feature for resource sampling must default to OFF. Find where its default is set, confirm it is disabled by default in config parse, settings UI default and runner prefs, fix any path that enables it implicitly, and cite file:line.

## Evidence

## Result
No change needed. `hard_quota_opt_in` (setting `gameModeQuotasEnabled`) defaults to false at `crates/flamewm-platform/src/settings/product.rs:370`; the settings UI key at `app_impl_3.rs:628` and the runner gate (`QuotaGate::open`, `resource_systemd_backend.rs:207`) only act when it is enabled.
