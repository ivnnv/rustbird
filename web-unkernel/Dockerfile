# Debian 13 (trixie) arm64, the same user space as Unkernel's Debian guest, for building rustbird-gui.
FROM debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl build-essential pkg-config cmake clang git perl \
      libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
      libfontconfig-dev libfreetype-dev libx11-dev libx11-xcb-dev libxcb1-dev \
      libxcb-xkb-dev libxcb-randr0-dev libxcb-xfixes0-dev libxcb-shape0-dev \
      libasound2-dev libssl-dev libzstd-dev libdbus-1-dev libgbm-dev libegl-dev \
    && rm -rf /var/lib/apt/lists/*
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain nightly-2026-05-06
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
