# Äldsta systemet vars PipeWire-filer räcker. Rust lånas från den som bygger.
FROM debian:12
RUN apt-get update && apt-get install -y --no-install-recommends build-essential pkg-config clang cmake nasm ca-certificates \
    libpipewire-0.3-dev libspa-0.2-dev libxkbcommon-dev libwayland-dev && rm -rf /var/lib/apt/lists/*
