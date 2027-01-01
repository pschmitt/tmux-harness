#!/usr/bin/env bash
# Google's libraries start classes whose names are in the manifest. Fails if the
# shrinker took one of them, or its constructor, out of the release.

set -euo pipefail

main() {
  local build="${1:?usage: check-started-by-name.sh BUILD_DIR}"
  local usage="$build/outputs/mapping/release/usage.txt"
  local -a manifests names
  local name lost=0

  mapfile -t manifests < <(find "$build/intermediates/merged_manifests/release" -name AndroidManifest.xml)
  if [[ ! -r "$usage" || "${#manifests[@]}" -eq 0 ]]
  then
    echo "There is no release in $build" >&2
    return 2
  fi

  mapfile -t names < <(sed -nE 's/.*android:name="(com\.google\.firebase\.components|backend):([^"]+)".*/\2/p' "${manifests[@]}" | sort -u)

  for name in "${names[@]}"
  do
    # A class that is gone is a line of its own; one that lost something has a colon and what it lost below it
    if awk -v name="$name" '
      /^[^ ]/ { inside = ($0 == name ":"); if ($0 == name) found = 1 }
      inside && / void <init>\(\)$/ { found = 1 }
      END { exit !found }
    ' "$usage"
    then
      echo "The release cannot start $name: proguard-rules.pro has to keep it with its constructor" >&2
      lost=1
    fi
  done

  echo "${#names[@]} classes are started by their names"
  return "$lost"
}

main "$@"
