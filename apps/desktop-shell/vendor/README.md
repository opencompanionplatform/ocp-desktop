# Temporary node-gyp tar 8 compatibility patch

Build-time dependency only. Do not ship this archive as a runtime resource.
The source is the published MIT-licensed node-gyp 12.4.0 npm archive, with
upstream SHA512 integrity pinned in Prepare-OcpNodeGypTar8.ps1. The original
license and notices remain in the repacked archive.

Changes: node-gyp version becomes 12.4.0-ocp.1, its tar dependency is pinned
to 8.1.3, and the streamed extraction call uses an async pipeline destination
with tar.extract({ input: source, ... }). Existing SHA256 validation, file
filter, warning callback, temporary extraction and copy-after-verification
logic remain unchanged. No other source changes are intended.

The reviewed archive SHA256 is
301E3827288476533187A1B08E8D368F1C51EA5A048A2EA2F1700AE5BC213FAE.
The npm lockfile also records SHA512 integrity.

Reproduction: obtain node-gyp@12.4.0 using npm pack with --ignore-scripts;
run Prepare-OcpNodeGypTar8.ps1 with the upstream archive and a fresh output
directory using Windows PowerShell 5.1, Node 22.21.1 and npm 10.9.4.
The script refuses any upstream or output integrity mismatch. Review
the source delta before approving the local package for release.

After npm ci, run node --test test/node-gyp-tar8.test.mjs. The test uses
a synthetic loopback HTTP fixture and must reject a wrong checksum without
installing the header. The test does not build or execute a native addon.

Remove this fork and overrides once upstream supports a fixed tar release.
Local fork advisories require independent review; npm audit alone is not
proof that the vendored node-gyp source is free of vulnerabilities.

## Temporary temp cleanup patch

The MIT-licensed temp 0.9.4 archive is pinned by SHA512 in Prepare-OcpTempNativeCleanup.ps1.
The local fork 0.9.4-ocp.1 replaces rimraf with native fs.rm/fs.rmSync literal-path cleanup, retains retries, removes the old rimraf dependency and requires Node 22+.
Reviewed package SHA256: 596E0AE4480159B4D12E70D0A8C1B59B20A56154EDD0EA5419DEA94A90A2EF0A.
Reproduce using npm pack temp@0.9.4 --ignore-scripts, then Prepare-OcpTempNativeCleanup.ps1 with a fresh output directory.
Run npm run test:node to verify ASAR stream handling, glob exclusions, and cleanup including junction target preservation.
Both local forks are build-time only and require independent review. Remove overrides when upstream fixes are compatible.
