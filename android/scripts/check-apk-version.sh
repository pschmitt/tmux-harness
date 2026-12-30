#!/usr/bin/env bash
# usage: check-apk-version.sh APK
# Fails unless the APK has the versionCode of the checked-out commit, and cannot be debugged.
set -euo pipefail

want=$("$(dirname "${BASH_SOURCE[0]}")/version-code.sh")
aapt2=$(printf '%s\n' "${ANDROID_HOME:?}"/build-tools/*/aapt2 | sort -V | tail -n 1)
badging=$("$aapt2" dump badging "$1")
code=$(sed -n "s/^package:.* versionCode='\([^']*\)'.*/\1/p" <<<"$badging")
if [[ $code != "$want" ]]; then
  echo "::error::$1: versionCode ${code:-none}, not $want" >&2
  exit 1
fi
if grep -q '^application-debuggable' <<<"$badging"; then
  echo "::error::$1 can be debugged" >&2
  exit 1
fi
echo "$1: versionCode $code"
