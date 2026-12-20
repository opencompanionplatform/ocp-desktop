# Build and export a release Runtime bridge with the offline sherpa-onnx
# wake-word feature enabled. Run this only on a provisioned release builder
# that has the native toolchain required by sherpa-onnx-sys/ring.

[CmdletBinding()]
param(
    [ValidateSet('x86_64', 'arm64')][string]$Arch = 'arm64',
    [string]$OutputDirectory = '',
    [switch]$LocalBetaTrust,
    [switch]$StagingTrust,
    [string]$MarketplaceTrustRootFile = '',
    [string]$CargoTargetDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $OutputDirectory = Join-Path $scriptRoot "release\wake-word-$Arch-$stamp"
}
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null

$buildArgs = @{
    Profile = 'release'
    Arch = $Arch
    WakeWordSherpa = $true
}
if ($LocalBetaTrust) { $buildArgs.LocalBetaTrust = $true }
if ($StagingTrust) { $buildArgs.StagingTrust = $true }
if (-not [string]::IsNullOrWhiteSpace($MarketplaceTrustRootFile)) {
    $buildArgs.MarketplaceTrustRootFile = $MarketplaceTrustRootFile
}
if (-not [string]::IsNullOrWhiteSpace($CargoTargetDir)) {
    $buildArgs.CargoTargetDir = $CargoTargetDir
}

Write-Host "[WakeWord Release] Building arch=$Arch profile=release feature=wake-word-sherpa" -ForegroundColor Cyan
& (Join-Path $scriptRoot 'build.ps1') @buildArgs
if ($LASTEXITCODE -ne 0) { throw "Wake-word Runtime build failed with exit code $LASTEXITCODE" }

$stagedDir = Join-Path $scriptRoot "godot\bin\windows\$Arch"
$artifact = Join-Path $stagedDir 'ocp_desktop_runtime_ext.dll'
$manifest = Join-Path $stagedDir 'wake-word-runtime-artifact.json'
foreach ($path in @($artifact, $manifest)) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Expected wake-word release output was not produced: $path"
    }
}

$metadata = Get-Content -LiteralPath $manifest -Raw -Encoding UTF8 | ConvertFrom-Json
if ([string]$metadata.profile -ne 'release' -or [string]$metadata.feature -ne 'wake-word-sherpa' -or [bool]$metadata.networkFallback) {
    throw 'Wake-word release manifest failed the release/offline policy check.'
}

$artifactOut = Join-Path $OutputDirectory 'ocp_desktop_runtime_ext.dll'
$manifestOut = Join-Path $OutputDirectory 'wake-word-runtime-artifact.json'
Copy-Item -LiteralPath $artifact -Destination $artifactOut -Force
Copy-Item -LiteralPath $manifest -Destination $manifestOut -Force
$manifestHash = (Get-FileHash -LiteralPath $manifestOut -Algorithm SHA256).Hash.ToLowerInvariant()
$artifactHash = (Get-FileHash -LiteralPath $artifactOut -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -LiteralPath (Join-Path $OutputDirectory 'wake-word-runtime-artifact.json.sha256') -Encoding ASCII -Value "$manifestHash  wake-word-runtime-artifact.json"
Set-Content -LiteralPath (Join-Path $OutputDirectory 'ocp_desktop_runtime_ext.dll.sha256') -Encoding ASCII -Value "$artifactHash  ocp_desktop_runtime_ext.dll"

[ordered]@{
    schemaVersion = 1
    arch = $Arch
    feature = 'wake-word-sherpa'
    backend = 'sherpa-onnx-offline'
    networkFallback = $false
    manifestSha256 = $manifestHash
    artifactSha256 = $artifactHash
    provisionCommand = ".\provision_wake_word_runtime.ps1 -Artifact <dll> -Manifest <manifest> -ExpectedManifestSha256 $manifestHash -Arch $Arch"
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $OutputDirectory 'README.runtime-provision.json') -Encoding UTF8

Write-Host "[PASS] Wake-word release artifact exported: $OutputDirectory" -ForegroundColor Green
Write-Host "[PASS] Manifest SHA-256: $manifestHash" -ForegroundColor Green
Write-Host '[INFO] End-user machines provision this verified artifact and do not compile sherpa-onnx.' -ForegroundColor Cyan
