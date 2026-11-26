#!/usr/bin/env bash
# Condition script: exit 0 (true) when the player may leave, 1 (false) when
# their character is in an adventure listed in em-aventura.txt, one lid per
# line.
set -euo pipefail
cd "$(dirname "$0")"
[[ -f em-aventura.txt ]] || exit 0
if grep -qxF -- "$1" em-aventura.txt; then exit 1; fi
exit 0
