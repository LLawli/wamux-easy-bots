#!/usr/bin/env bash
# Every quality gate in one command. GitHub Actions runs this same script, so a
# local green means a CI green. All gates run even after a failure, and the
# summary at the end lists the ones that failed.
#
# Tool versions come from rust-toolchain.toml (Rust) and mise.toml (the rest).
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

# Used through Docker when shellcheck is not installed on the host.
SHELLCHECK_IMAGE="koalaman/shellcheck:v0.11.0"
# The Husky hooks are the files directly under .husky/ (.husky/_ is generated).
SHELL_SCRIPTS=(scripts/*.sh)
for f in .husky/*; do [[ -f "$f" ]] && SHELL_SCRIPTS+=("$f"); done

failed=()
gate() {
  local name="$1"; shift
  printf '\n\033[1m== %s ==\033[0m\n' "$name"
  if "$@"; then
    echo "ok"
  else
    echo "FAILED: $name"
    failed+=("$name")
  fi
}

# `command -v` is not enough: a mise shim is on PATH even when the pinned
# version is not installed, and then fails when called.
runs() { "$@" --version >/dev/null 2>&1; }

missing() {
  echo "$1 is not available: run 'mise install' (versions in mise.toml)" >&2
  return 1
}

rustdoc() {
  RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
}

deny() {
  runs cargo-deny || { missing cargo-deny; return; }
  cargo deny --locked check
}

# npm through mise, so the Node pinned in mise.toml is used even when another
# node comes first on PATH.
npm_() {
  if command -v mise >/dev/null; then mise exec -- npm "$@"; else npm "$@"; fi
}

npm_audit() {
  npm_ audit --audit-level=low
}

shellcheck_scripts() {
  if runs shellcheck; then
    shellcheck "${SHELL_SCRIPTS[@]}"
  elif runs docker; then
    docker run --rm -v "$PWD:/mnt:ro" -w /mnt "$SHELLCHECK_IMAGE" "${SHELL_SCRIPTS[@]}"
  else
    missing shellcheck
  fi
}

# The sticker tests convert real images and videos.
ffmpeg_webp() {
  ffmpeg -version >/dev/null 2>&1 || { echo "ffmpeg is not installed (the sticker tests need it)" >&2; return 1; }
  # Read whole first: `grep -q` would close the pipe early and, with
  # pipefail, ffmpeg's SIGPIPE would fail the gate.
  local encoders
  encoders="$(ffmpeg -hide_banner -encoders 2>/dev/null)"
  grep -q libwebp_anim <<<"$encoders" || {
    echo "this ffmpeg has no libwebp_anim encoder (the sticker tests need it)" >&2
    return 1
  }
}

workflows() {
  runs actionlint || { missing actionlint; return; }
  actionlint
}

gate "fmt"        cargo fmt --all --check
gate "ffmpeg"     ffmpeg_webp
gate "clippy"     cargo clippy --all-targets --all-features --locked -- -D warnings
gate "test"       cargo test --all-targets --all-features --locked
gate "doc"        rustdoc
gate "deny"       deny
gate "npm audit"  npm_audit
gate "shellcheck" shellcheck_scripts
gate "actionlint" workflows

echo
if ((${#failed[@]})); then
  echo "CI FAILED: ${failed[*]}"
  exit 1
fi
echo "CI PASSED"
