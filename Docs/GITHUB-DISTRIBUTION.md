# GitHub distribution

Thermo 0.20.0 is prepared for macOS (Apple Silicon ZIP) and Windows 11 x64 (MSI) downloads through GitHub Releases. Builds and release publication are currently deferred.
The README links to the latest release. The Windows MSI never includes or runs the PawnIO driver
installer; users install it from [upstream releases](https://github.com/namazso/PawnIO.Setup/releases/latest)
or the [official site](https://pawnio.eu). The signed sensor modules and their licence notices remain in the MSI.

## Building and publishing

1. Bump `Config/Version.txt` and `Config/BuildNumber.txt`, add the changelog entry, regenerate the Xcode
   project and commit. All release artefacts must carry that same clean source revision.
2. Run the manual **Windows release build** workflow (`.github/workflows/windows-release.yml`) on that
   revision. It builds with `ports/installer/build-msi.ps1`, checks the MSI file table for driver exclusion,
   and uploads the MSI and its receipt as the `thermo-windows` Actions artefact.
3. On the build Mac, mirror the live feed, build and verify the macOS app, run the required release
   checks, and publish with `Tools/publish-release.sh`. Download the Windows Actions artefact and stage
   it with `Tools/publish-windows-release.sh --msi <MSI>`. Both scripts verify provenance and sign the
   update manifests using the existing Keychain key. The private key never goes to GitHub.
4. Push `main` and the release tag. Create a draft GitHub release for that tag, upload both installers,
   their receipts, platform-specific signed manifests and `SHA256SUMS`, then publish the draft.
5. Upload immutable artefacts to the LAN feed first and the mutable `stable.json` entry points last,
   following [UPDATES.md](UPDATES.md). Existing clients continue using their configured update feed.

GitHub hosts manual downloads. This release does not migrate installed clients to a GitHub update feed,
add GitHub Pages, change the trust model, or publish a new Linux package. The macOS app remains ad-hoc
signed without notarization; the Windows MSI remains unsigned. Manifest signatures authenticate
updates; they do not remove Gatekeeper or SmartScreen warnings.

## Future update-feed migration (not implemented)

A public static feed may later point to GitHub assets. Before changing defaults, preserve the installed
build's immutable manifest and installer for Windows rollback seeding, validate redirect/download rules
and the existing stale-feed, key-rotation and quarantine checks on every platform. Keep the LAN feed
available during migration. Linux packaging remains documented in [LINUX-INSTALL.md](LINUX-INSTALL.md).
