#!/usr/bin/env bash
# One-time setup of a fresh clone: the pinned tools, the Git hooks (Husky) and
# the jj formatter. Safe to run again.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v rustup >/dev/null; then
  echo "rustup is required: https://rustup.rs" >&2
  exit 1
fi
# Installs the toolchain pinned in rust-toolchain.toml.
rustup show active-toolchain

if command -v mise >/dev/null; then
  mise trust --quiet mise.toml
  mise install
  npm=(mise exec -- npm)
else
  echo "mise is not installed: install the tools in mise.toml at those versions by hand" >&2
  npm=(npm)
fi

# `prepare` runs husky, which points core.hooksPath at .husky/_.
"${npm[@]}" ci
echo "git hooks: $(git config core.hooksPath)"

if [[ -d .jj ]] && command -v jj >/dev/null; then
  # `jj fix` formats in place, which a hook cannot do.
  jj config set --repo fix.tools.rustfmt.command '["rustfmt", "--emit", "stdout", "--edition", "2024"]'
  jj config set --repo fix.tools.rustfmt.patterns '["glob:**/*.rs"]'
  echo "jj: 'jj fix' formats Rust files with rustfmt"
  echo "jj: the hooks run under jj only through the jj wrapper (CONTRIBUTING.md, 'Hooks under jj')"
fi
