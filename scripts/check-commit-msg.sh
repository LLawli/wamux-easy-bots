#!/usr/bin/env bash
# Checks one commit message against the project rules (CONTRIBUTING.md):
# a Conventional Commits subject, and no tool attribution trailers.
#
# Usage: scripts/check-commit-msg.sh <file>   (the commit-msg hook)
#        scripts/check-commit-msg.sh -        (message on stdin, used by CI)
set -euo pipefail

TYPES="feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert"
SUBJECT_RE="^(${TYPES})(\([a-z0-9._/-]+\))?!?: [^ ].*$"
MAX_SUBJECT=72

src="${1:?usage: check-commit-msg.sh <file>|-}"
if [[ "$src" == "-" ]]; then msg="$(cat)"; else msg="$(cat "$src")"; fi

# Git strips comment lines after this hook runs, so ignore them here too.
msg="$(grep -v '^#' <<<"$msg" || true)"
subject="$(head -n1 <<<"$msg")"

# Commits Git writes on its own, and fixups meant to be squashed before merge.
if [[ "$subject" =~ ^(Merge|Revert\ \"|fixup!|squash!|amend!) ]]; then
  exit 0
fi

errors=()
if ! [[ "$subject" =~ $SUBJECT_RE ]]; then
  errors+=("subject must follow Conventional Commits: <type>(<scope>)?: <description>, type one of ${TYPES//|/, }")
fi
if ((${#subject} > MAX_SUBJECT)); then
  errors+=("subject is ${#subject} characters, the limit is ${MAX_SUBJECT}")
fi
if [[ "$(sed -n 2p <<<"$msg")" != "" ]]; then
  errors+=("the second line must be blank, between subject and body")
fi
if grep -qiE '^(co-authored-by: .*(claude|copilot|gpt|anthropic|openai)|claude-session:)|generated with (claude|copilot|chatgpt)' <<<"$msg"; then
  errors+=("tool attribution is not allowed in commit messages")
fi

if ((${#errors[@]})); then
  printf 'commit message rejected:\n' >&2
  printf '  - %s\n' "${errors[@]}" >&2
  printf '  subject: %s\n' "$subject" >&2
  exit 1
fi
