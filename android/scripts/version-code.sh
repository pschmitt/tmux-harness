#!/usr/bin/env bash
# Prints the versionCode of the checked-out commit: how many commits lead to it. So a later build always installs over
# an earlier one, and F-Droid offers it. main must never be rewritten to fewer commits.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")"
if [[ "$(git rev-parse --is-shallow-repository 2>/dev/null)" != false ]]; then
  echo "the versionCode needs the whole git history (actions/checkout: fetch-depth: 0)" >&2
  exit 1
fi
git rev-list --count HEAD
