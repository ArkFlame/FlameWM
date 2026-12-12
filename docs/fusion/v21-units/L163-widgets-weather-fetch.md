V21-OPEN
# L163-widgets-weather-fetch

## Ownership
May edit crates/flamewm-shell/src/weather_host.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Weather: fetch only when the widget or popup is visible and data older than TTL; one in-flight request; backoff on failure.

## Evidence
