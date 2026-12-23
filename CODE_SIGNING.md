# OCP Code Signing & Release Integrity Policy

This document describes the release-integrity and Windows code-signing status of Open Companion Platform (OCP). The [official release integrity policy](https://github.com/opencompanionplatform/ocp-releases/blob/main/CODE_SIGNING.md) and the notes for each release describe the status of its exact artifacts.

> [!IMPORTANT]
> **OCP v0.1.0** is the first official Stable Windows release (December 23, 2026). Its Stable update manifest is Ed25519-signed; the Windows x64 and ARM64 installers and OCP distribution are Authenticode unsigned. The project Owner explicitly accepted this status for v0.1.0 only. These are different trust mechanisms. See the [v0.1.0 release notes](https://github.com/opencompanionplatform/ocp-releases/releases/tag/v0.1.0) for the exact published SHA-256 digests and acceptance scope.

## Project and distribution

- Public Desktop source: [opencompanionplatform/ocp-desktop](https://github.com/opencompanionplatform/ocp-desktop)
- Official release distribution: [opencompanionplatform/ocp-releases](https://github.com/opencompanionplatform/ocp-releases/releases)
- License: [Apache License 2.0](LICENSE)
- Project maintainer and current release approver: Watchara Warin

Preview, RC, local and test artifacts are not approved Stable releases. The earlier SignPath Foundation application was not approved; OCP does not claim that SignPath provides a certificate, sponsorship or signing for its releases. No provider is mandatory in the current release plan. A future publicly trusted Authenticode provider and RFC 3161 timestamping may be adopted after review and authorization.

## Signatures and integrity

| Control | Verifies | Does not establish |
| --- | --- | --- |
| SHA-256 digest | Artifact bytes match the published checksum | Publisher identity |
| Ed25519 update-manifest signature | Authenticity and integrity of a manifest under the trusted update key, including the listed artifact digests | Authenticode identity of the Windows executables |
| Authenticode | Windows binary signature and certificate identity/chain, when present and valid | Product acceptance or reproducibility |
| Source and build provenance | Traceability to the exact approved source and build | Byte-for-byte reproducibility unless independently demonstrated |

The Stable updater must verify the signed manifest and the exact artifact bytes against its authenticated metadata before applying an update. An unsigned manifest is not trusted production update metadata.

For v0.1.0, the signed update manifest digest is `db9608fa313a839333c4e65c6b07399e4e5bfa495d3e1df6f1d443a2a6701ba9`. The release notes identify the exact public source revision, approved asset digests and acceptance scope. Do not describe an unsigned installer as Authenticode-signed or imply its checksum establishes publisher identity.

## Release provenance and acceptance

- Bind the exact approved source revision, public source export, release tag and build inputs to each release architecture.
- Verify the required CI, package, security, and product-acceptance evidence against that candidate. Reuse earlier valid evidence only when the approved release policy permits it.
- Record exceptions explicitly; a skipped test is not a passing test. The v0.1.0 performance soak was `NOT_RUN_OWNER_ACCEPTED`, not a performance PASS.
- Independently verify signatures, artifact digests and release provenance.
- Keep release preparation, signing authorization and final publication authorization distinct.
- Publish Stable artifacts only through the official release repository after the required approvals. Exceptions accepted for v0.1.0 do not automatically authorize future releases.

The public source revision used for v0.1.0 is [a806cccf4632c2ce902b2ba7860e218139a9d2f8](https://github.com/opencompanionplatform/ocp-desktop/tree/a806cccf4632c2ce902b2ba7860e218139a9d2f8). Later source or documentation revisions do not change the contents or provenance of that existing release.

## Signing and account security

The project maintainer reviews changes to release workflows, trust roots, signing rules and signing configuration. Contributions from other authors require maintainer review before merging. Signing privileges may only be delegated through documented authorization.

- Maintainers with release access must use multi-factor authentication.
- Production private keys and signing credentials must remain under protected Owner-controlled custody and must never be committed or included in public artifacts.
- Verify an artifact's actual Authenticode status before making any claims about its publisher.
- Never sign or publish a build that has not passed its applicable release gates. Do not disable endpoint protection.

## Signing scope and Godot Runtime boundary

OCP-owned components include the launcher, kernel, native companion host, update checker, OCP GDExtension, Desktop Shell and Windows setup executable. Any future Authenticode signing must be limited to the reviewed, approved signing scope. Third-party components retain their own licenses, provenance and identity.

OCP uses an official Godot executable to host its Godot project/PCK and applies the Windows Per-Monitor-V2 manifest required for multi-monitor DPI behavior. The resource edit invalidates the original upstream Authenticode signature; the invalid signature is removed before the manifest is embedded.

The resulting `ocp-runtime.exe` retains Godot's upstream product identity, is recorded as `godot-upstream-derivative-pmv2`, remains unsigned after the patch and is excluded from the OCP-owned signing selection. It must not be represented as an OCP-authored or OCP-signed executable.

## User verification

Download the architecture matching your computer from the [official release page](https://github.com/opencompanionplatform/ocp-releases/releases). Compare the file's SHA-256 with the corresponding digest in the release notes:

```powershell
Get-FileHash .\<downloaded-file> -Algorithm SHA256
Get-AuthenticodeSignature .\<downloaded-installer.exe> |
    Select-Object Status, SignerCertificate
```

For the exact v0.1.0 unsigned distribution, an unsigned Authenticode status is expected; it is not a Windows publisher identity verification. Do not run an artifact whose digest or signature status conflicts with its release documentation.

Installed builds support normal Windows uninstallation. For portable builds, exit OCP before deleting the extracted application directory. User data can be removed separately if a complete reset is desired.

## Security and privacy

Report vulnerabilities privately via the [Security Policy](SECURITY.md). See [PRIVACY.md](PRIVACY.md) and the [public Privacy Policy](https://ocp-store-prd.pages.dev/privacy/) for optional hosted and network-service features.

Documentation updated: **December 23, 2026**.
