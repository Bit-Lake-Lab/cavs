#!/usr/bin/env bash
# Builds release artifacts inside a manylinux_2_28 container (AlmaLinux 8, glibc 2.28), so the
# Linux binaries and libcavs_sdk.so run on any distribution with glibc 2.28 or newer (Debian 10+,
# Ubuntu 20.04+, RHEL/Alma/Rocky 8+, Amazon Linux 2023), not only on the runner's own release.
#
# Run from the repository root on a Linux runner of the target architecture:
#   .github/scripts/manylinux-build.sh <target-triple> <cargo build args...>
# e.g. .github/scripts/manylinux-build.sh x86_64-unknown-linux-gnu --release -p cavs-ffi
#
# The script re-runs itself in the container, then checks that no built ELF file needs a glibc
# symbol newer than 2.28.
set -euo pipefail

MAX_GLIBC_MINOR=28

if [ "${CAVS_IN_MANYLINUX:-}" != "1" ]; then
  target="$1"
  case "$target" in
    x86_64-unknown-linux-gnu) image=quay.io/pypa/manylinux_2_28_x86_64 ;;
    aarch64-unknown-linux-gnu) image=quay.io/pypa/manylinux_2_28_aarch64 ;;
    *) echo "unsupported target: $target" >&2; exit 2 ;;
  esac
  exec docker run --rm \
    -e CAVS_IN_MANYLINUX=1 -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
    -e CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}" \
    -v "$PWD":/io -w /io "$image" \
    bash .github/scripts/manylinux-build.sh "$@"
fi

target="$1"; shift
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable >/dev/null
# shellcheck disable=SC1091
. "$HOME/.cargo/env"
rustc --version
cargo build --locked --target "$target" "$@"

status=0
for f in "${CARGO_TARGET_DIR}/${target}"/release/* "${CARGO_TARGET_DIR}/${target}"/debug/*; do
  [ -f "$f" ] || continue
  [ "$(head -c 4 "$f" | od -An -tx1 | tr -d ' \n')" = "7f454c46" ] || continue   # ELF files only
  need=$(objdump -T "$f" | grep -oE 'GLIBC_2\.[0-9]+' | sort -t. -k2 -n -u | tail -1)
  echo "$(basename "$f"): ${need:-no versioned glibc symbols}"
  if [ -n "$need" ] && [ "${need#GLIBC_2.}" -gt "$MAX_GLIBC_MINOR" ]; then
    echo "::error::$(basename "$f") needs $need, newer than glibc 2.$MAX_GLIBC_MINOR" >&2
    status=1
  fi
done
chown -R "$HOST_UID:$HOST_GID" "$CARGO_TARGET_DIR"
exit $status
