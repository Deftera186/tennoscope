# APT repository (Debian/Ubuntu)

Published from the release `.deb`s to the `gh-pages` branch by
`.github/workflows/apt.yml` on every published stable release, and served at
`https://deftera186.github.io/tennoscope` (`stable` suite, `main` component). Before signing,
the workflow checks that the tag is public and stable and that the package is `tenno-scope`,
versioned to match the tag, for `amd64`.

Each release adds one package to the existing pool. An unavailable pool or an attempt to
replace a published package with different bytes stops the workflow.

## Keys

- Signing identity: `TennoScope APT` (ed25519, 2-year expiry). Verify out of
  band against fingerprint `FE3674F54C65B279EF5C5E8EEE1607F85A9EB802`.
- The public key is committed here as `key.asc` and served at the repo root;
  the install guide pins it via `signed-by` (never the deprecated `apt-key`).
- Rotation: publish the successor fingerprint through a channel users already trust and give
  users time to install the public key before signing with it. The release job rejects a
  signing key that does not match `key.asc`. A branch or prerelease is not a rotation trigger.

## After a publish

1. Verify the served `dists/stable/InRelease` with the trusted public key.
2. Verify the SHA256 of the served `main/binary-amd64/Packages` against that `InRelease`.
3. Check `Package`, `Version`, `Architecture` and `SHA256` for the expected `.deb`.
   A commit on `gh-pages` is not proof that Pages is serving the new index.

## Local verification

`./scripts/test-build-apt-repo.sh` exercises unsigned repository generation with fixture
packages. It does not test the signing key, the public Pages deployment or an APT client.
