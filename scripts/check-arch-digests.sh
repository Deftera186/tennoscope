#!/bin/sh
# The recipes on main must point to public artifacts with matching SHA-256 digests.
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

arch_pkgbuild=packaging/arch/PKGBUILD
bin_pkgbuild=packaging/arch-bin/PKGBUILD

# First match in each file is the declaration.
arch_ver=$(sed -n 's/^pkgver=\(.*\)$/\1/p' "$arch_pkgbuild" | head -1)
arch_sha=$(sed -n "s/^sha256sums=(['\"]\([0-9a-f]\{64\}\)['\"].*/\1/p" "$arch_pkgbuild" | head -1)
bin_ver=$(sed -n 's/^pkgver=\(.*\)$/\1/p' "$bin_pkgbuild" | head -1)
bin_sha=$(sed -n "s/^sha256sums=(['\"]\([0-9a-f]\{64\}\)['\"].*/\1/p" "$bin_pkgbuild" | head -1)

for pair in "arch PKGBUILD pkgver:$arch_ver" "arch PKGBUILD sha256sums:$arch_sha" \
  "arch-bin PKGBUILD pkgver:$bin_ver" "arch-bin PKGBUILD sha256sums:$bin_sha"; do
  case "$pair" in
    *:) echo "no value found for ${pair%:}" >&2; exit 1 ;;
  esac
done

if [ "$arch_ver" != "$bin_ver" ]; then
  echo "arch package versions disagree:" >&2
  echo "  $arch_pkgbuild  $arch_ver" >&2
  echo "  $bin_pkgbuild  $bin_ver" >&2
  exit 1
fi
pkgver=$arch_ver

tmp_dir=$(mktemp -d "${TMPDIR:-/tmp}/tennoscope-arch-digests.XXXXXX")
trap 'rm -rf "$tmp_dir"' 0
trap 'exit 1' HUP INT TERM

base=https://github.com/Deftera186/tennoscope
curl --fail --location --retry 3 --output "$tmp_dir/source.tar.gz" \
  "$base/archive/refs/tags/v${pkgver}.tar.gz"
curl --fail --location --retry 3 --output "$tmp_dir/binary.deb" \
  "$base/releases/download/v${pkgver}/TennoScope_${pkgver}_amd64.deb"
(
  cd "$tmp_dir"
  printf '%s  source.tar.gz\n%s  binary.deb\n' "$arch_sha" "$bin_sha" | sha256sum --check -
)
echo "Arch source and binary digests match v$pkgver"
