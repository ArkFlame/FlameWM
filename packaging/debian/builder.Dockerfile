# The image is supplied by scripts/build-deb from packaging/target-baseline.toml;
# this default only serves a manual `docker build`.
# Default must match packaging/target-baseline.toml: ubuntu:22.04 is glibc 2.35, bookworm is 2.36.
ARG DEBIAN_IMAGE=ubuntu:22.04
FROM ${DEBIAN_IMAGE}
ENV DEBIAN_FRONTEND=noninteractive RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN apt-get update && apt-get install -y --no-install-recommends build-essential pkg-config curl ca-certificates git python3 python3.11 python3-pip dpkg-dev fakeroot xz-utils zip tar gzip file binutils \
    libinput-dev libseat-dev libsystemd-dev libgbm-dev libdrm-dev libudev-dev libx11-dev libdbus-1-dev libpulse-dev libxkbcommon-dev libxft-dev libfontconfig1-dev libegl1-mesa-dev libgles2-mesa-dev libpam0g-dev libxi-dev libssl-dev libwayland-dev xwayland \
 && ln -sf /usr/bin/python3.11 /usr/bin/python3 \
 && rm -rf /var/lib/apt/lists/*
# Must satisfy the workspace `rust-version` in Cargo.toml (1.89); cargo refuses to
# build a package whose declared minimum is newer than the selected toolchain.
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.89.0
RUN rustup component add rustfmt clippy && chmod -R a+rwX /opt/rustup /opt/cargo
