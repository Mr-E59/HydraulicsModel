# The D0 reference platform as a container: x86-64 Ubuntu 24.04, gcc 13.3.0,
# glibc 2.39. A fallback for machines that are not on it (docs/PHASE1_PLAN.md §5);
# cloud sessions and WSL2 Ubuntu 24.04 are already on it.
#
#   docker build --platform linux/amd64 -t hydraulicsmodel .
#   docker run --rm -it --platform linux/amd64 -v "$PWD":/src -w /src hydraulicsmodel
#
# The default command runs tools/setup.sh (must print READY; exit 2 means the
# image's toolchain no longer matches the reference) and then tools/check.sh.
# On Apple Silicon or other non-x86 hosts --platform linux/amd64 runs under
# emulation: slow, but results are still x86-64 glibc results.
FROM --platform=linux/amd64 ubuntu:24.04

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH

# gcc 13.3.0 and glibc 2.39 are Ubuntu 24.04's own versions.
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential git python3 patch curl ca-certificates \
 && rm -rf /var/lib/apt/lists/*

# rustup-init from static.rust-lang.org, checked against its published SHA-256;
# the toolchain itself comes from rust-toolchain.toml.
RUN cd /tmp \
 && url=https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init \
 && curl --proto '=https' --tlsv1.2 -fsSO "$url" \
 && echo "$(curl --proto '=https' --tlsv1.2 -fsS "$url.sha256" | cut -d' ' -f1)  rustup-init" | sha256sum -c - \
 && chmod +x rustup-init \
 && ./rustup-init -y --no-modify-path --profile minimal --default-toolchain none \
 && rm rustup-init \
 && chmod -R a+w "$RUSTUP_HOME" "$CARGO_HOME"

# Install the pinned toolchain (rustc, rustfmt, clippy, wasm32 target) into the image.
COPY rust-toolchain.toml /tmp/toolchain/rust-toolchain.toml
RUN cd /tmp/toolchain && rustup toolchain install \
 && cd /tmp/toolchain && rustup show

# Mounted repo is owned by the host user.
RUN git config --system --add safe.directory '*'

WORKDIR /src
CMD ["bash", "-c", "tools/setup.sh && tools/check.sh"]
