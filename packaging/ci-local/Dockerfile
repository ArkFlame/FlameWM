# Test image for scripts/ci-local: the pinned Debian baseline plus the PulseAudio packages that
# .github/workflows/ci.yml installs before `cargo test` (the CI step that starts a headless server).
# Only the test-time packages are added here; the build dependencies come from the baseline.
# Mirrors what ci.yml provides on the ubuntu runner for the check job: the IBM Plex and FreeFont
# families the text tests measure, zstd (the `tar --zstd` interop tests exec it), and a D-Bus
# session daemon (the bus tests connect to one). `scripts/ci-local` starts the daemon.
ARG BASE_IMAGE=flamewm-deb-baseline:jammy
FROM ${BASE_IMAGE}
RUN apt-get update \
    && apt-get install -y --no-install-recommends pulseaudio pulseaudio-utils zstd dbus \
        fonts-ibm-plex fonts-freefont-ttf \
    && rm -rf /var/lib/apt/lists/*
