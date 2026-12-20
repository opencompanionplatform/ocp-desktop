# Provision a prebuilt wake-word-enabled OCP Runtime bridge on machines that do
# not have the native compiler toolchain required by sherpa-onnx-sys/ring.
# The caller must supply a trusted SHA-256 for the release manifest; the manifest
# then pins the Runtime DLL hash, architecture, backend, and offline-only policy.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Artifact,
    [Parameter(Mandatory = $true)][string]$Manifest,
    [Parameter(Mandatory = $true)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedManifestSha256,
    [ValidateSet('x86_64', 'arm64')][string]$Arch = 'arm64',
    [switch]$VerifyOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path

function Resolve-File([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "$Label was not found: $Path"
    }
    return (Resolve-Path -LiteralPath $Path).Path
}

function Get-PeMachine([string]$Path) {
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        if ($stream.Length -lt 128) { throw 'Runtime artifact is too small to be a PE image.' }
        $reader = New-Object IO.BinaryReader($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw 'Runtime artifact is not an MZ/PE image.' }
        $stream.Position = 0x3c
        $peOffset = $reader.ReadInt32()
        if ($peOffset -lt 0 -or ($peOffset + 6) -gt $stream.Length) { throw 'Runtime artifact has an invalid PE header offset.' }
        $stream.Position = $peOffset
        if ($reader.ReadUInt32() -ne 0x00004550) { throw 'Runtime artifact has an invalid PE signature.' }
        return $reader.ReadUInt16()
    }
    finally {
        $stream.Dispose()
    }
}

$artifactPath = Resolve-File $Artifact 'Wake-word Runtime artifact'
$manifestPath = Resolve-File $Manifest 'Wake-word Runtime manifest'
$manifestHash = (Get-FileHash -LiteralPath $manifestPath -Algorithm SHA256).Hash.ToLowerInvariant()
if ($manifestHash -ne $ExpectedManifestSha256.ToLowerInvariant()) {
    throw "Wake-word manifest SHA-256 mismatch. expected=$($ExpectedManifestSha256.ToLowerInvariant()) actual=$manifestHash"
}

try {
    $metadata = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json -ErrorAction Stop
}
catch {
    throw "Wake-word manifest is invalid JSON: $($_.Exception.Message)"
}

if ([int]$metadata.schemaVersion -ne 1) { throw 'Unsupported wake-word artifact manifest schema.' }
if ([string]$metadata.feature -ne 'wake-word-sherpa') { throw 'Manifest does not identify a wake-word-sherpa build.' }
if ([string]$metadata.backend -ne 'sherpa-onnx-offline') { throw 'Manifest does not identify the approved offline sherpa-onnx backend.' }
if ([bool]$metadata.networkFallback) { throw 'Wake-word artifact must not declare a network fallback.' }
if ([string]$metadata.arch -ne $Arch) { throw "Wake-word artifact architecture mismatch. manifest=$($metadata.arch) requested=$Arch" }
$expectedTarget = if ($Arch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
if ([string]$metadata.target -ne $expectedTarget) { throw "Wake-word artifact target mismatch. manifest=$($metadata.target) expected=$expectedTarget" }
if ([string]$metadata.profile -ne 'release') { throw "Wake-word Runtime must be provisioned from a release build; manifest profile=$($metadata.profile)" }
if ([string]$metadata.artifact -ne 'ocp_desktop_runtime_ext.dll') { throw 'Manifest contains an unexpected Runtime artifact name.' }

$artifactHash = (Get-FileHash -LiteralPath $artifactPath -Algorithm SHA256).Hash.ToLowerInvariant()
$expectedArtifactHash = ([string]$metadata.sha256).Trim().ToLowerInvariant()
if ($expectedArtifactHash -notmatch '^[0-9a-f]{64}$') { throw 'Manifest contains an invalid Runtime artifact SHA-256.' }
if ($artifactHash -ne $expectedArtifactHash) {
    throw "Wake-word Runtime SHA-256 mismatch. expected=$expectedArtifactHash actual=$artifactHash"
}

$machine = Get-PeMachine $artifactPath
$expectedMachine = if ($Arch -eq 'arm64') { 0xAA64 } else { 0x8664 }
if ($machine -ne $expectedMachine) {
    throw ('Wake-word Runtime PE architecture mismatch. expected=0x{0:X4} actual=0x{1:X4}' -f $expectedMachine, $machine)
}

Write-Host ("[PASS] Wake-word artifact verified: arch={0} sha256={1}" -f $Arch, $artifactHash) -ForegroundColor Green
Write-Host '[PASS] Manifest declares sherpa-onnx-offline with networkFallback=false.' -ForegroundColor Green
if ($VerifyOnly) {
    Write-Host '[VERIFY-ONLY] Runtime bridge was not modified.' -ForegroundColor Cyan
    exit 0
}

$destDir = Join-Path $scriptRoot "godot\bin\windows\$Arch"
$dest = Join-Path $destDir 'ocp_desktop_runtime_ext.dll'
New-Item -ItemType Directory -Force -Path $destDir | Out-Null

$copied = $false
$lastError = $null
for ($attempt = 1; $attempt -le 20; $attempt++) {
    try {
        Copy-Item -LiteralPath $artifactPath -Destination $dest -Force
        $copied = $true
        break
    }
    catch [System.IO.IOException] {
        $lastError = $_
        Start-Sleep -Milliseconds 150
    }
}
if (-not $copied) {
    if ($null -ne $lastError) { throw $lastError }
    throw "Failed to stage wake-word Runtime bridge: $dest"
}

Copy-Item -LiteralPath $manifestPath -Destination (Join-Path $destDir 'wake-word-runtime-artifact.json') -Force
[ordered]@{
    schemaVersion = 1
    provisionedAtUtc = [DateTime]::UtcNow.ToString('o')
    arch = $Arch
    artifactSha256 = $artifactHash
    manifestSha256 = $manifestHash
    compilerRequiredOnThisMachine = $false
} | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath (Join-Path $destDir 'wake-word-runtime-provision.json') -Encoding UTF8

Write-Host "[PASS] Wake-word Runtime staged: $dest" -ForegroundColor Green
Write-Host '[INFO] No compiler installation was required on this machine.' -ForegroundColor Cyan
