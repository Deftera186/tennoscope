Name:           tennoscope
# Tracks the newest stable tag, never a prerelease. Source0 fetches that tag's
# tarball, so an untagged version has nothing to build, and rpm.vercmp sorts
# v0.12.1-rc1 above v0.12.0, which would have dnf serving a release candidate
# as the newest build in a channel documented as the stable install path.
Version:        0.15.1
Release:        1%{?dist}
Summary:        Local-first Warframe collection and relic companion
License:        GPL-3.0-only
URL:            https://github.com/Deftera186/tennoscope
# No -debuginfo: the vendored Rust sources trip brp-mangle-shebangs (inner
# attributes like #![no_std] read as shebangs), and a leaf GUI gains nothing
# from a debug package worth the size.
%global debug_package %{nil}
Source0:        %{url}/archive/refs/tags/v%{version}.tar.gz
# Vendored dependencies (COPR chroots have no network): cargo vendor output and
# the installed node_modules, regenerated per release (see README).
Source1:        tennoscope-vendor-%{version}.tar.zst
Source2:        tennoscope-node-modules-%{version}.tar.zst
BuildRequires:  cargo
BuildRequires:  clang
BuildRequires:  gcc
BuildRequires:  gcc-c++
BuildRequires:  libappindicator-gtk3-devel
BuildRequires:  libglvnd-devel
BuildRequires:  make
BuildRequires:  mesa-libEGL-devel
BuildRequires:  mesa-libgbm-devel
BuildRequires:  openssl-devel
BuildRequires:  pipewire-devel
BuildRequires:  pnpm
BuildRequires:  webkit2gtk4.1-devel
BuildRequires:  wget
# check() runs the reward-reader tests, which shell out to tesseract for real.
BuildRequires:  tesseract
BuildRequires:  tesseract-langpack-eng

Requires:       gtk3
Requires:       pipewire-libs
Requires:       webkit2gtk4.1
Requires:       xdg-utils
# The relic overlay shells out to tesseract; the collection browser works
# without it, so this stays a recommendation, not a requirement.
Recommends:     tesseract
# Wine's virtual-desktop mode nests the game where the normal window search
# cannot see it, so the X11 path walks an xwininfo tree instead. Only that
# mode reaches for it, so it stays a recommendation, not a requirement.
Recommends:     xwininfo

%description
TennoScope reads a running Warframe process without modifying it and keeps a
local copy of your collection. When a relic cracks it recognises the rewards
on screen and prices them in platinum and ducats from warframe.market,
counting only sellers who are online. No account, no telemetry, no Overwolf.
%prep
# Explicit extraction (not %%autosetup -a): a silently skipped -a flag once
# shipped a vendor-less tree to the builders. Every section below cds
# explicitly: rpm only guarantees the build root, never the source dir.
cd "%{_builddir}"
%autosetup -n %{name}-%{version}
cd "%{_builddir}/%{name}-%{version}"
tar --zstd -xf %{SOURCE1}
tar --zstd -xf %{SOURCE2}
mv node_modules app/node_modules
test -d vendor -a -d app/node_modules || { echo "vendored sources missing after extraction" >&2; exit 1; }
# pnpm 10 self-installs the packageManager-pinned version on every invocation;
# with no network that kills the build before it starts. Pin it off locally.
printf '\nmanage-package-manager-versions=false\n' >> app/.npmrc
mkdir -p .cargo
printf '[source.crates-io]\nreplace-with = "vendored-sources"\n[source.vendored-sources]\ndirectory = "vendor"\n' > .cargo/config.toml
%build
cd "%{_builddir}/%{name}-%{version}"
export CARGO_TARGET_DIR=%{_builddir}/target
export CARGO_NET_OFFLINE=true
# node_modules is vendored: no install step, and no network to install from.
pnpm --dir app build
# tauri/custom-protocol is mandatory: without it generate_context!() bakes in
# the dev-server URL and the release binary opens a connection-refused WebView.
cargo build --release --locked --offline -p tennoscope --features tauri/custom-protocol

%install
cd "%{_builddir}/%{name}-%{version}"
install -Dm755 %{_builddir}/target/release/tennoscope %{buildroot}%{_bindir}/tennoscope
install -Dm644 packaging/tennoscope.desktop %{buildroot}%{_datadir}/applications/tennoscope.desktop
install -Dm644 app/src-tauri/icons/128x128.png %{buildroot}%{_datadir}/icons/hicolor/128x128/apps/tennoscope.png
install -Dm644 LICENSE %{buildroot}%{_datadir}/licenses/%{name}/LICENSE
install -Dm644 THIRD_PARTY_NOTICES.md %{buildroot}%{_datadir}/doc/%{name}/THIRD_PARTY_NOTICES.md
%check
cd "%{_builddir}/%{name}-%{version}"
export CARGO_TARGET_DIR=%{_builddir}/target
export CARGO_NET_OFFLINE=true
RUSTFLAGS="${RUSTFLAGS:-} -C debug-assertions=on" \
  cargo test --workspace --locked --offline
pnpm --dir app check
%files
%{_bindir}/tennoscope
%{_datadir}/applications/tennoscope.desktop
%{_datadir}/icons/hicolor/128x128/apps/tennoscope.png
%{_datadir}/licenses/%{name}/LICENSE
%{_datadir}/doc/%{name}/THIRD_PARTY_NOTICES.md

%changelog
* Sun Dec 13 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.15.1-1
- Track the newest stable tag, v0.15.1
* Thu Dec 10 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.15.0-1
- Track the newest stable tag, v0.15.0
* Fri Oct 30 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.14.0-1
- Track the newest stable tag, v0.14.0
* Sun Oct 11 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.13.1-1
- Track the newest stable tag, v0.13.1
* Fri Oct 02 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.13.0-1
- Track the newest stable tag, v0.13.0
* Wed Sep 30 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.12.0-1
- Track the newest stable tag, v0.12.0
* Tue Sep 22 2026 Deftera186 <https://github.com/Deftera186/tennoscope/issues> - 0.11.0-1
- Initial COPR recipe
