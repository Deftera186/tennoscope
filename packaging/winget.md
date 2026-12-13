# Winget packaging

Manifests for [`winget-pkgs`](https://github.com/microsoft/winget-pkgs), targeting the per-user
NSIS installer attached to each GitHub release. It is not code-signed; SmartScreen reputation is
disclosed in [`../docs/install.md`](../docs/install.md). A local manifest or open pull request
does not make the package installable from the public index.

## Layout

These files map 1:1 onto a winget-pkgs version directory:

| Here | In `manifests/d/Deftera186/TennoScope/<version>/` |
| --- | --- |
| `Deftera186.TennoScope.yaml` | `Deftera186.TennoScope.yaml` |
| `Deftera186.TennoScope.installer.yaml` | `Deftera186.TennoScope.installer.yaml` |
| `Deftera186.TennoScope.locale.en-US.yaml` | `Deftera186.TennoScope.locale.en-US.yaml` |

Keep this directory manifest-only. CI validates it as a directory manifest with
`winget validate --manifest packaging/winget`, and a README parked here makes winget
reject the whole set as rootless.

## New release checklist

1. Download the `*-setup.exe` for the new tag and hash it:
   `sha256sum TennoScope_*_x64-setup.exe`.
2. Copy the three manifests, bump `PackageVersion`, the `InstallerUrl`, and the
   `InstallerSha256` (uppercase hex, as `winget-create` emits).
3. Local Windows VM first: `winget validate --manifest <dir>`, then `winget install --manifest
   <dir>` once `winget settings --enable LocalManifestFiles` is on. CI's `windows-latest` runner
   repeats the validate.
4. Submit one version per pull request. Monitor validation and moderation. If Microsoft asks
   for a contributor agreement, the contributor must review and accept it personally. Confirm
   the merged version appears in the public index before advertising `winget install`.

## Scope notes

- `Scope: user` matches the installer (per-user, no UAC). `UpgradeBehavior:
  install`: NSIS reinstalls over the same directory.
- Silent switches are `/S` (stock NSIS). Never add a script installer.
- The manifests pin a version-specific release URL, never `releases/latest`.
- `LicenseUrl` and `PrivacyUrl` point at `LICENSE` and [`PRIVACY.md`](../PRIVACY.md) on
  `raw.githubusercontent.com`. winget-pkgs' URL check has failed with a 503 on
  `github.com/.../blob/...` pages.
- [Policy 1.5.1](https://learn.microsoft.com/windows/package-manager/package/windows-package-manager-policies#151)
  asks apps that access, collect or send personal information for a `PrivacyUrl`, and
  moderators enforce it.
- Moderators reject manifests below the schema version winget-pkgs supports. When that version
  rises, move the three `$schema` lines and `ManifestVersion` together.
