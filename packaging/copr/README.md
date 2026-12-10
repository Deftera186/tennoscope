# COPR (Fedora) packaging

Project: [`deftera/tennoscope`](https://copr.fedorainfracloud.org/coprs/deftera/tennoscope/).
The project page lists the enabled Fedora chroots. COPR signs the packages it
builds itself, so nothing in this repository holds a packaging key: the spec has no signing
section and no key file lives under `packaging/copr/`.

## What the project serves

This COPR builds only what has been submitted to it, and submission is manual, so it can lag
the newest release. `sudo dnf install tennoscope` installs the newest build the COPR holds; the
[packages page](https://copr.fedorainfracloud.org/coprs/deftera/tennoscope/packages/) lists
that version and its build status. To take a release the COPR has not caught up with, install
the `.rpm` off that release:

```bash
sudo dnf install ./TennoScope-<ver>-1.x86_64.rpm
```

## Layout

- `tennoscope.spec`: source recipe, a locked Cargo workspace plus the pnpm frontend, same
  shape as [`../arch/PKGBUILD`](../arch/PKGBUILD) with a raw binary install and no Tauri
  bundle step. `Name:` is `tennoscope`, which is what users install.
- For a stable release, set `Version:` and add the matching `%changelog` entry. `Source0`
  names the stable tag archive. Do not point the spec at an untagged commit or a prerelease.

## Submit a build

The COPR build runs offline. Its SRPM needs the tag archive (`Source0`), a `vendor/` tree
from the locked Cargo dependencies (`Source1`), and a Linux x86-64 `node_modules/` tree
from the frozen pnpm lockfile (`Source2`). The spec names the archives and their expected
layout. Stage `Source0` explicitly if the local RPM configuration disables source fetching.

Generate both dependency trees in a clean environment from the tagged checkout. Do not
archive a developer's `app/node_modules`: pnpm embeds absolute paths in `.modules.yaml`
and the `.bin` launchers. Use neutral build, home and store paths, check the extracted
archives for workstation paths and private configuration, and verify their contents before
submitting the SRPM. A successful upload is not a successful build: check the resulting
version in every enabled chroot.

Users enable it with:

```bash
sudo dnf copr enable deftera/tennoscope && sudo dnf install tennoscope
```

## Notes

- `%check` runs the locked Rust workspace tests offline and `pnpm --dir app check`.
- tesseract is a `Recommends`, not a `Requires`, for the same reason it is an `optdepends`
  on Arch: the collection browser runs without OCR.
- xwininfo is a `Recommends` for the same shape of reason: only Wine's virtual-desktop mode
  reaches for it, because that mode nests the game where the normal window search cannot
  see it. The Fedora package is `xwininfo`; `xorg-x11-apps` was obsoleted by individual
  packages. A missing one is not a silent failure, it reads
  `Screen capture failed: xwininfo is not installed` on the Diagnostics `Reward observer` row.
- No workflow in this repository submits the spec to COPR.
