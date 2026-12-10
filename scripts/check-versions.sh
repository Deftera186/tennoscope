#!/bin/sh
# Arch recipes stay on their last verified stable release until both input digests exist.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

# First match in each file is the declaration; everything after it is a dependency's version.
workspace=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
tauri=$(sed -n 's/.*"version": *"\(.*\)".*/\1/p' app/src-tauri/tauri.conf.json | head -1)
package=$(sed -n 's/.*"version": *"\(.*\)".*/\1/p' app/package.json | head -1)

for pair in "Cargo.toml:$workspace" "tauri.conf.json:$tauri" \
  "app/package.json:$package"; do
  case "$pair" in
    *:) echo "no version found in ${pair%:}" >&2; exit 1 ;;
  esac
done

if [ "$workspace" = "$tauri" ] && [ "$workspace" = "$package" ]; then
  echo "application versions agree: $workspace"
  exit 0
fi

echo "release versions disagree:" >&2
echo "  Cargo.toml         $workspace" >&2
echo "  tauri.conf.json    $tauri" >&2
echo "  app/package.json   $package" >&2
exit 1
