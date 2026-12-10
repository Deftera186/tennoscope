# Releasing TennoScope

A push to `main` runs CI. A `v*` tag builds a GitHub **draft**. Publishing that draft makes the downloads public; it does not mean every package manager has updated.

## Choose the version

Use a patch for fixes and a minor for new features or incompatible changes before 1.0; see the [version policy](CHANGELOG.md). A stable tag is `vX.Y.Z`. A release candidate uses the same base application version and a prerelease tag such as `vX.Y.Z-rc1`. It does not update stable package recipes.

## Prepare the candidate

1. Start from a clean checkout of `main`. Review the changes since the last stable tag, including database upgrades and access to game accounts. Confirm that the access-mode disclosures and enforcement match the candidate's behavior. Stop if account access or a privacy finding is unresolved. Use disposable fixtures, never a player's running session, to test the candidate.
2. Set the application version in `Cargo.toml`, `app/src-tauri/tauri.conf.json` and `app/package.json`. Run `cargo update --workspace --offline` and review `Cargo.lock`. Leave downstream recipes on their last verified release until the new artifacts and digests are public.
3. Move the player-facing changes in `[Unreleased]` to a dated section in [CHANGELOG.md](CHANGELOG.md). Leave an empty `[Unreleased]` and update both comparison links. State whether an older binary can open a database upgraded by this release.
4. Install the [build prerequisites](packaging/README.md#common-preparation). From the repository root, run the checks on the final candidate:

   ```sh
   ./scripts/check-versions.sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace --locked
   (cd app && pnpm install --frozen-lockfile && pnpm exec tsc -b && pnpm check)
   ```

5. Inspect the proposed source archive, fixtures, screenshots, vendored inputs and notes for player identifiers, secrets, personal email addresses and workstation paths. Check the commit and tagger identities are the public ones you intend to use. Commit only the reviewed release files. Require successful **Rust**, **Rust (Windows)**, **Frontend** and **Packaging** checks on the exact `main` commit before pushing its annotated tag. Do not move a public tag or push unrelated local tags.

## Verify the draft

Wait for the [Release workflow](.github/workflows/release.yml) on the tag. A green run on a different commit is not evidence for the draft.

- Check the title (`TennoScope vX.Y.Z`), tag, commit and prerelease flag. Download draft assets through authenticated GitHub access. A public download URL cannot verify a private draft.
- Require the x86-64 AppImage, `.deb`, `.rpm` and Windows NSIS installer. Check package versions and architectures. The AppImage must launch its bundled executable, retain `GDK_BACKEND=x11` and require no GLIBC symbol newer than 2.35. The `.deb` and `.rpm` have a newer libc floor; see the [install guide](docs/install.md#debian-ubuntu-fedora).
- Check the Debian `Depends` field against the binary's actual GLIBC requirement. An incompatible package must be refused by APT, not installed and left unable to start.
- Current release candidates report their base version as the installed version. A client on `X.Y.Z-rc1` therefore does not offer `X.Y.Z-rc2` for the same base. Do not promote that beta upgrade path until `rc1` → `rc2` → stable works with installed clients.
- Require the AppImage and installer `.sig` files. Stable releases carry `latest.json` and `latest-beta.json`; prereleases carry `latest-beta.json` only. Give the [feed verifier](scripts/verify-update-feed.sh) the intended `--tag`, not a tag read from the feed. It checks both platform URLs, the downloaded files and their signed filenames against the configured updater key. Compare that key with the key in the previous release: passing with a new key does not make installed clients trust it. An updater signature is not Windows Authenticode signing.
- Replace generated notes with the dated changelog entry and a link to the [install guide](docs/install.md). Call out upgrade restrictions and untested platforms where relevant. Do not include commit-email lists, local paths, private support correspondence or logs.

Publish only after these checks pass. Confirm the public release and its downloads resolve. For a stable release, verify GitHub's `releases/latest` and both updater feeds serve the intended version. Creating a draft does not change the public beta feed. A prerelease is not on the beta update channel until the feed on the current `releases/latest` points to that **published** tag; do not promote a scratch tag or replace a newer promotion with an older one.

## Verify stable distribution

Track each channel separately. A queued build or open pull request is not an available package.

| Channel | Completion evidence |
| --- | --- |
| [APT](packaging/apt/README.md) | The publish workflow succeeded. The served `InRelease` verifies under the committed public key, its SHA256 covers `main/binary-amd64/Packages`, and the `tenno-scope` stanza for this version hashes to the released `.deb`. |
| [Arch recipes](packaging/arch.md) | Change `pkgver` and `sha256sums` together in both recipes. `./scripts/check-arch-digests.sh` must verify the public source archive and `.deb`. These are repository recipes, not AUR packages. |
| [Gentoo overlay](packaging/gentoo.md) | Both `games-util/tennoscope` and `games-util/tennoscope-bin` ebuilds are on the overlay's default branch. Check the binary ebuild's `.deb` basename as well as its tag. Both Manifests match the public inputs and overlay `pkgcheck` passed. |
| [Fedora COPR](packaging/copr/README.md) | Check `Version:`, `%changelog` and all three SRPM sources. Inspect the extracted archives, including owner/group metadata, for workstation identifiers. Verify a successful build and the published package in each enabled chroot. |
| [winget](packaging/winget.md) | Update the three manifests together: version, installer URL and SHA256 of the public installer. Validate the directory. Report a submission as pending until it merges and appears in the index. The contributor must review any CLA personally; do not close an older PR solely because a new one exists. |

The [AppImage catalog](packaging/appimage.md) follows the GitHub release; do not resubmit its listing. [Flathub](packaging/flathub.md) is not a release channel. Prereleases do not go to stable package repositories.

## Withdraw a release

Stop promotions. Record the affected version, which channels served it and whether the previous binary can open an upgraded database. Removing a GitHub release does not retract downloaded binaries or packages. Restore any beta feed that points to a withdrawn tag; verify both public feeds. Coordinate removal from active downstream indexes, including the affected `.deb` in the APT pool and a newly signed index. Publish recovery instructions and use a new version for the correction. Preserve the tag as the record of what shipped.
