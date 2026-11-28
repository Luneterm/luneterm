#!/usr/bin/env bash
# Runs crates/luneterm/tests/profile_shells.rs on Linux in a throwaway Docker container (rust:1.92)
# with zsh, dash, fish and git installed, so every shell the blocks are written for runs for real
# (on the Mac pwsh is the one the container lacks). The repo is mounted read-only; target dir,
# cargo home and rustup state live in the named volumes of check-linux.sh, which this script
# creates if missing and removes nothing from (only its own --rm container).
#
# Fails if the test fails, or if its output says `not run: <shell>` for zsh, bash, sh, fish or
# git: a block that was never run must not ship.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

for v in target cargo rustup; do
  docker volume inspect "luneterm-linux-$v" >/dev/null 2>&1 || docker volume create "luneterm-linux-$v" >/dev/null
done

out="$(mktemp)"
trap 'rm -f "$out"' EXIT

set +e
docker run --rm \
  -v "$root:/work:ro" \
  -v luneterm-linux-target:/target \
  -v luneterm-linux-cargo:/usr/local/cargo \
  -v luneterm-linux-rustup:/usr/local/rustup \
  -e CARGO_TARGET_DIR=/target \
  -w /work \
  rust:1.92 \
  bash -c '
    set -euo pipefail
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq >/dev/null
    apt-get install -y -qq zsh dash fish git >/dev/null
    for s in zsh bash dash fish git; do command -v "$s" >/dev/null || { echo "missing in the container: $s" >&2; exit 1; }; done
    echo "+ cargo test -p luneterm --test profile_shells --locked -- --nocapture"
    cargo test -p luneterm --test profile_shells --locked -- --nocapture
  ' 2>&1 | tee "$out"
status=${PIPESTATUS[0]}
set -e

if [ "$status" -ne 0 ]; then
  echo "check-profile-shells: the test failed (exit $status)" >&2
  exit "$status"
fi
if grep -Eq '^not run: (zsh|bash|sh|fish|git)$' "$out"; then
  echo "check-profile-shells: a shell did not run:" >&2
  grep -E '^not run: ' "$out" >&2
  exit 1
fi
echo "check-profile-shells: all passed ($(grep -E '^not run: ' "$out" | tr '\n' ' ')not run)"
