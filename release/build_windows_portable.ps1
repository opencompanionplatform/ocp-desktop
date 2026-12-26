[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidatePattern('^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$')]
    [string]$Version,
    [ValidateSet('arm64', 'x86_64')][string]$Arch = 'arm64',
    # Frozen in BUILD-INFO and shared by Godot and Rust Native at runtime.
    # Do not select UDP for an architecture without matching physical acceptance.
    [ValidateSet('file', 'udp')][string]$MovementTransport,
    [Parameter(Mandatory = $true)][string]$BuildGodotExe,
    [Parameter(Mandatory = $true)][string]$RuntimeGodotExe,
    [ValidateRange(10, 300)][int]$GodotExportTimeoutSeconds = 120,
    [string]$OutputDirectory = '',
    [string]$StoreOrigin = 'https://ocp-store-prd.pages.dev',
    [string]$StarterPackagePath = '',
    [string]$EffectStarterPackagePath = '',
    # Preview RC update trust is explicitly configured at build time.
    # Never put Ed25519 private signing material in the bundle.
    [string]$PreviewUpdateManifestUrl = '',
    [string]$PreviewUpdateKeyId = '',
    [string]$PreviewUpdatePublicKeyBase64 = '',
    [switch]$EnablePreviewAutomaticChecks,
    [switch]$StagingTrust,
    # Release 0.1 Store Basic: signed packages remain mandatory; stale signed
    # revocations are advisory. Explicit opt-in, not the Runtime default.
    [switch]$StoreBasicTrust,
    # Candidate-only strict online release trust; never publish these QA builds.
    [switch]$CloudManagedTrust,
    [string]$MarketplaceTrustRootFile = '',
    [long]$MarketplaceTrustMinSequence = 0,
    # QA-only: reuse a compiled Godot editor PCK exported in an active Windows
    # session. A hash/source-attested receipt is mandatory; production rejects it.
    [string]$PreExportedPckPath = '',
    [string]$PreExportedPckReceiptPath = '',
    # Sprint 2 explicit QA opt-in. Never set on publishable production builds.
    [switch]$AgentNativeApprovalQa
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# This integration entry point is production-only. Private diagnostic builds
# remain on their isolated QA source reference. Reject legacy QA arguments
# before resolving paths, invoking tools or creating output directories.
if ($StagingTrust -or $CloudManagedTrust -or $AgentNativeApprovalQa -or
    -not [string]::IsNullOrWhiteSpace($MarketplaceTrustRootFile) -or $MarketplaceTrustMinSequence -ne 0 -or
    -not [string]::IsNullOrWhiteSpace($PreExportedPckPath) -or
    -not [string]::IsNullOrWhiteSpace($PreExportedPckReceiptPath) -or
    $Version -match '(?i)-(?:local(?:\.|$)|[0-9a-z.-]*qa[0-9a-z.-]*$)') {
    throw 'PRODUCTION_BUILDER_PRIVATE_QA_ONLY: use the isolated private QA source and runner.'
}
if ($StoreOrigin -cne 'https://ocp-store-prd.pages.dev') {
    throw 'PRODUCTION_BUILDER_STORE_ORIGIN_REJECTED: production requires the pinned Store origin.'
}

$releaseRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = Split-Path -Parent $releaseRoot
. (Join-Path $releaseRoot 'Stage-OcpStudioNativeTool.ps1')
. (Join-Path $releaseRoot 'Resolve-OcpWindowsMovementTransport.ps1')
. (Join-Path $releaseRoot 'Resolve-OcpProductionCloudConfig.ps1')
$productionCloudConfig = Resolve-OcpProductionCloudConfig -ConfigPath (Join-Path $releaseRoot 'production-cloud-public.json')
# All Windows entry points (including CI) go through this policy.
# File remains available for explicitly scoped local x64 diagnostics only.
$MovementTransport = Resolve-OcpWindowsMovementTransport -Arch $Arch -Requested $MovementTransport -AllowLocalFile:($Version -match '-local\.' -and -not $CloudManagedTrust)
Write-Host "[OCP Release] locked movement transport arch=$Arch transport=$MovementTransport"

# RC15+ or S9RC is the first public candidate with an integrated pinned preview feed.
# Read only PUBLIC metadata from source control. The private Ed25519 seed never
# enters the build machine, bundle, GitHub Actions, or Cloudflare.
$rcMatch = [regex]::Match($Version, '^0\.1\.0-rc\.(?<number>[0-9]+)$')
$s9Preview = $Version -cmatch '^0\.1\.0-s9rc\.[0-9]{8}(?:\.[0-9]+)?$'
if (($s9Preview -or ($rcMatch.Success -and [int]$rcMatch.Groups['number'].Value -ge 15)) -and -not $AgentNativeApprovalQa) {
    $pinName = if ($s9Preview) { 's9rc-preview-feed.json' } else { 'preview-update-feed.json' }
    $pinPath = Join-Path $releaseRoot $pinName
    if (-not (Test-Path -LiteralPath $pinPath -PathType Leaf)) { throw 'RC15+ or S9RC requires committed preview feed public metadata.' }
    $pin = Get-Content -LiteralPath $pinPath -Raw | ConvertFrom-Json
    if ($pin.schema -cne 'ocp.preview-feed-configuration/1' -or $pin.channel -cne 'preview' -or
        $pin.automaticChecks -ne $true) { throw 'RC15+ or S9RC preview feed public configuration is invalid.' }
    if (($PreviewUpdateManifestUrl -and $PreviewUpdateManifestUrl -cne $pin.manifestUrl) -or
        ($PreviewUpdateKeyId -and $PreviewUpdateKeyId -cne $pin.keyId) -or
        ($PreviewUpdatePublicKeyBase64 -and $PreviewUpdatePublicKeyBase64 -cne $pin.publicKeyBase64)) {
        throw 'RC15+ or S9RC build cannot override its committed preview trust root.'
    }
    $PreviewUpdateManifestUrl = [string]$pin.manifestUrl
    $PreviewUpdateKeyId = [string]$pin.keyId
    $PreviewUpdatePublicKeyBase64 = [string]$pin.publicKeyBase64
    $EnablePreviewAutomaticChecks = $true
}
# An official binary must be reproducible from the exact commit claimed by
# BUILD-INFO. QA-only source experiments may still use their isolated runners.
$enforceCommittedSource = $Version -notmatch '-local\.' -and -not $AgentNativeApprovalQa -and
    [string]::IsNullOrWhiteSpace($PreExportedPckPath)
$releaseSourceCommit = (& git -C $repoRoot rev-parse HEAD | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $releaseSourceCommit -notmatch '^[a-f0-9]{40}$') {
    throw 'Release source commit cannot be resolved.'
}
if ($enforceCommittedSource) {
    $sourceChanges = @(& git -C $repoRoot status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE -ne 0 -or $sourceChanges.Count -gt 0) {
        throw 'Publishable release source must have a clean Git working tree before build. Commit all changes first.'
    }
}
# Honor the same Cargo output location used by the build process. Isolated
# Git worktrees share a target cache to avoid duplicating multi-GB Rust builds.
$cargoTargetOverride = [Environment]::GetEnvironmentVariable('CARGO_TARGET_DIR')
$cargoOutputRoot = if ([string]::IsNullOrWhiteSpace($cargoTargetOverride)) {
    Join-Path $repoRoot 'target'
} else {
    [IO.Path]::GetFullPath($cargoTargetOverride)
}
$nativeHostCargoOutputRoot = if ([string]::IsNullOrWhiteSpace($cargoTargetOverride)) {
    Join-Path $repoRoot 'spike\native-companion-window\target'
} else {
    $cargoOutputRoot
}
$runtimeRoot = Join-Path $repoRoot 'apps\desktop-runtime'
$desktopShellRoot = Join-Path $repoRoot 'apps\desktop-shell'
$animationStudioRoot = Join-Path $repoRoot 'apps\animation-studio\app'
$godotProject = Join-Path $runtimeRoot 'godot'
if ($CloudManagedTrust) {
    if ($Version -notmatch '-local\.' -or $StagingTrust -or $StoreBasicTrust -or $AgentNativeApprovalQa -or
        [string]::IsNullOrWhiteSpace($MarketplaceTrustRootFile) -or $MarketplaceTrustMinSequence -lt 5 -or
        [string]::IsNullOrWhiteSpace($OutputDirectory) -or $StoreOrigin -cne 'https://ocp-store-prd.pages.dev') {
        throw 'Cloud candidate requires isolated -local.* QA, explicit approved root/floor, production Store origin and dedicated output.'
    }
    $MarketplaceTrustRootFile = (Resolve-Path -LiteralPath $MarketplaceTrustRootFile -ErrorAction Stop).Path
    $expectedCloudPin = Get-Content -LiteralPath (Join-Path $repoRoot 'config/marketplace-trust/cloud-candidate/marketplace-root.json') -Raw | ConvertFrom-Json
    $candidatePin = Get-Content -LiteralPath $MarketplaceTrustRootFile -Raw | ConvertFrom-Json
    foreach ($field in @('keyId','publicKeyHex','custody','trustDomain','issuedAt','expiresAt')) {
        if ($candidatePin.$field -cne $expectedCloudPin.$field) { throw 'Cloud candidate pin differs from the committed authorized public pin.' }
    }
} elseif ($MarketplaceTrustRootFile -or $MarketplaceTrustMinSequence -ne 0) {
    throw 'Cloud candidate root/floor requires -CloudManagedTrust.'
}
if ($StoreBasicTrust) {
    if ($Version -notmatch '^0\.1\.0(?:-s9rc\.[0-9]+)?$') {
        throw 'Store Basic Trust is scoped to OCP 0.1.0 and S9 RC versions only.'
    }
    if ($StoreOrigin -cnotin @('https://ocp-store-staging.pages.dev', 'https://ocp-store-prd.pages.dev')) {
        throw 'Store Basic Trust requires the exact approved OCP Store HTTPS origin.'
    }
    if ($AgentNativeApprovalQa) { throw 'Store Basic release cannot combine with experimental Native Approval QA.' }
}
if ($AgentNativeApprovalQa) {
    if ($Version -notmatch '(?i)-[0-9a-z.-]*qa[0-9a-z.-]*$') {
        throw 'Native Approval QA requires an explicit -qa prerelease version; never reuse local.65.'
    }
    if (-not $StagingTrust) { throw 'Native Approval QA requires StagingTrust.' }
    if ($OutputDirectory -eq '' -or [System.IO.Path]::GetFullPath($OutputDirectory).TrimEnd('\') -eq
        [System.IO.Path]::GetFullPath((Join-Path $releaseRoot 'out')).TrimEnd('\')) {
        throw 'Native Approval QA requires a dedicated OutputDirectory outside the release default.'
    }
    if ($StoreOrigin -ne 'https://ocp-store-staging.pages.dev') {
        throw 'Native Approval QA may use staging Store origin only.'
    }
}
# The RC preview feed is opt-in and must be pinned to a 32-byte Ed25519 key.
# Fail closed on partially populated or untrusted update configuration.
$previewFields = @($PreviewUpdateManifestUrl.Trim(), $PreviewUpdateKeyId.Trim(), $PreviewUpdatePublicKeyBase64.Trim())
$previewConfigured = @($previewFields | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }).Count -gt 0
if ($previewConfigured) {
    if (-not $s9Preview -and $Version -notmatch '-rc\.[0-9]+$') { throw 'Preview update feed is permitted only on versioned release candidates.' }
    if (@($previewFields | Where-Object { [string]::IsNullOrWhiteSpace($_) }).Count -gt 0) {
        throw 'Preview update requires manifest URL, key ID, and public key together.'
    }
    $url = $null
    if (-not [Uri]::TryCreate($PreviewUpdateManifestUrl, [UriKind]::Absolute, [ref]$url) -or
        $url.Scheme -cne 'https' -or -not [string]::IsNullOrEmpty($url.UserInfo) -or
        -not [string]::IsNullOrEmpty($url.Query) -or -not [string]::IsNullOrEmpty($url.Fragment)) {
        throw 'Preview update feed must be an HTTPS URL with no credentials, query, or fragment.'
    }
    if ($PreviewUpdateKeyId -cnotmatch '^[A-Za-z0-9._:-]{1,128}$') { throw 'Preview update key ID is invalid.' }
    try { $rawPreviewPublicKey = [Convert]::FromBase64String($PreviewUpdatePublicKeyBase64) }
    catch { throw 'Preview public key is not valid base64.' }
    if ($rawPreviewPublicKey.Length -ne 32 -or
        [Convert]::ToBase64String($rawPreviewPublicKey) -cne $PreviewUpdatePublicKeyBase64) {
        throw 'Preview public key must be exactly 32 bytes in canonical base64.'
    }
    [Array]::Clear($rawPreviewPublicKey, 0, $rawPreviewPublicKey.Length)
}
if ($EnablePreviewAutomaticChecks -and -not $previewConfigured) {
    throw 'Automatic preview checks require a complete pinned preview feed.'
}
$targetTriple = if ($Arch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
$artifactName = "ocp-windows-$Arch-$Version.zip"
$localQaBuild = ($Version -match '-local\.')

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $releaseRoot 'out'
}
$OutputDirectory = [System.IO.Path]::GetFullPath($OutputDirectory)
$desktopShellPackageOutput = Join-Path $OutputDirectory ".desktop-shell-$Arch-$Version"
$godotExportProject = Join-Path $OutputDirectory ".godot-export-$Arch-$Version"
$godotPckHostProject = Join-Path $OutputDirectory ".godot-pck-host-$Arch-$Version"
$localPckPacker = Join-Path $releaseRoot 'tools\Pack-OcpLocalRuntimePck.gd'
$pckVerifier = Join-Path $releaseRoot 'Test-OcpRuntimePck.ps1'
$bundle = Join-Path $OutputDirectory "ocp-windows-$Arch-$Version"
$zipPath = Join-Path $OutputDirectory $artifactName
$manifestPath = Join-Path $OutputDirectory 'update-manifest.unsigned.json'
$godotExportLog = Join-Path $OutputDirectory "godot-export-$Arch-$Version.log"
# Production never accepts a pre-exported PCK or a workstation receipt.
# The private QA implementation remains unchanged in its source reference.
$preExportedPck = $false
$preExportedReceipt = $null
$crossHostQa = $false
$exportSha = ''
$coreFontSource = Join-Path $godotProject 'assets\fonts\NotoSansThai-VF.ttf'
$coreFontLicenseSource = Join-Path $godotProject 'assets\fonts\OFL-NotoSansThai.txt'
if (-not (Test-Path -LiteralPath $coreFontSource -PathType Leaf)) { throw "Bundled Noto Sans Thai font not found: $coreFontSource" }
if (-not (Test-Path -LiteralPath $coreFontLicenseSource -PathType Leaf)) { throw "Bundled Noto Sans Thai license not found: $coreFontLicenseSource" }
$starterPackageFilename = 'character.bible-1.0.1.ocp'
if ([string]::IsNullOrWhiteSpace($StarterPackagePath)) {
    $fromEnvironment = [Environment]::GetEnvironmentVariable('OCP_EMBEDDED_STARTER_PACKAGE')
    if (-not [string]::IsNullOrWhiteSpace($fromEnvironment)) {
        $StarterPackagePath = $fromEnvironment
    }
    else {
        $StarterPackagePath = Join-Path $releaseRoot ('starter-local\\' + $starterPackageFilename)
    }
}
$StarterPackagePath = [System.IO.Path]::GetFullPath($StarterPackagePath)
if (-not (Test-Path -LiteralPath $StarterPackagePath -PathType Leaf)) {
    throw "Embedded Bible starter package not found: $StarterPackagePath. Supply -StarterPackagePath or OCP_EMBEDDED_STARTER_PACKAGE."
}

$effectStarterPackageFilename = 'effect.starter-neon-1.0.0.ocp'
if ([string]::IsNullOrWhiteSpace($EffectStarterPackagePath)) {
    $effectFromEnvironment = [Environment]::GetEnvironmentVariable('OCP_EMBEDDED_STARTER_EFFECT_PACK')
    if (-not [string]::IsNullOrWhiteSpace($effectFromEnvironment)) {
        $EffectStarterPackagePath = $effectFromEnvironment
    }
    else {
        $EffectStarterPackagePath = Join-Path $releaseRoot ('starter-local\\' + $effectStarterPackageFilename)
    }
}
$EffectStarterPackagePath = [System.IO.Path]::GetFullPath($EffectStarterPackagePath)
if (-not (Test-Path -LiteralPath $EffectStarterPackagePath -PathType Leaf)) {
    throw "Embedded Starter FX package not found: $EffectStarterPackagePath. Supply -EffectStarterPackagePath or OCP_EMBEDDED_STARTER_EFFECT_PACK."
}

foreach ($path in @($BuildGodotExe, $RuntimeGodotExe)) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Godot executable not found: $path"
    }
}

# Release/export builds must not share the repo with a live source Runtime. A
# running Godot/Kernel/Desktop Shell can hold generated DLL/PCK resources and
# make the headless editor appear to hang until the export timeout. Fail fast
# with an actionable message instead of silently producing a local fallback.
try {
    $repoNeedle = $repoRoot.ToLowerInvariant()
    $liveRepoProcesses = @(Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object {
        $commandLine = [string]$_.CommandLine
        if ([string]::IsNullOrWhiteSpace($commandLine)) { return $false }
        $lower = $commandLine.ToLowerInvariant()
        $lower.Contains($repoNeedle) -and $_.Name -in @(
            'ocp-godot-pmv2.exe',
            'ocp-kernel.exe',
            'ocp-skill-worker.exe',
            'ocp-native-companion-window-spike.exe',
            'OCP-Desktop-Dev.exe',
            'electron.exe'
        )
    })
    if ($liveRepoProcesses.Count -gt 0) {
        $summary = ($liveRepoProcesses | ForEach-Object { "$($_.Name) PID=$($_.ProcessId)" }) -join ', '
        throw "OCP source Runtime is still running from this repo: $summary. Exit OCP before building a portable/release artifact."
    }
}
catch {
    if ($_.Exception.Message -like 'OCP source Runtime is still running*') { throw }
    Write-Warning "Could not verify source Runtime process state before build: $($_.Exception.Message)"
}

function Resolve-GodotCliExecutable {
    param([Parameter(Mandatory = $true)][string]$Executable)

    $resolved = (Resolve-Path -LiteralPath $Executable).Path
    if ($resolved -match '_console\.exe$') {
        return $resolved
    }

    $directory = Split-Path -Parent $resolved
    $baseName = [System.IO.Path]::GetFileNameWithoutExtension($resolved)
    $consoleCandidate = Join-Path $directory ($baseName + '_console.exe')
    if (Test-Path -LiteralPath $consoleCandidate -PathType Leaf) {
        Write-Host "[OCP Release] Godot CLI resolved to console executable: $consoleCandidate"
        return $consoleCandidate
    }

    Write-Warning "Godot console companion was not found next to '$resolved'. CLI export will use the supplied executable, which may detach on Windows."
    return $resolved
}

function Get-WindowsPeArchitecture {
    param([Parameter(Mandatory = $true)][string]$Executable)

    $stream = [System.IO.File]::Open((Resolve-Path -LiteralPath $Executable).Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
    try {
        $reader = [System.IO.BinaryReader]::new($stream)
        try {
            $stream.Position = 0x3c
            $peOffset = $reader.ReadInt32()
            if ($peOffset -le 0 -or $peOffset + 6 -gt $stream.Length) {
                throw "Invalid PE header in: $Executable"
            }
            $stream.Position = $peOffset
            if ($reader.ReadUInt32() -ne 0x00004550) {
                throw "Invalid PE signature in: $Executable"
            }
            switch ($reader.ReadUInt16()) {
                0xAA64 { return 'arm64' }
                0x8664 { return 'x86_64' }
                default { throw "Unsupported Godot PE architecture in: $Executable" }
            }
        }
        finally { $reader.Dispose() }
    }
    finally { $stream.Dispose() }
}

$buildGodotCli = Resolve-GodotCliExecutable -Executable $BuildGodotExe
$buildHostArch = Get-WindowsPeArchitecture -Executable $buildGodotCli
$buildHostTriple = if ($buildHostArch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
$runtimeGodotResolved = (Resolve-Path -LiteralPath $RuntimeGodotExe).Path
if ($runtimeGodotResolved -match '_console\.exe$') {
    throw 'RuntimeGodotExe must be the target GUI runtime executable, not the Godot console companion.'
}
$runtimeGodotArch = Get-WindowsPeArchitecture -Executable $runtimeGodotResolved
if ($runtimeGodotArch -ne $Arch) {
    throw "Runtime Godot architecture mismatch: expected $Arch, found $runtimeGodotArch ($runtimeGodotResolved)"
}
Write-Host "[OCP Release] Godot build host architecture=$buildHostArch target architecture=$Arch runtime architecture=$runtimeGodotArch"

if (-not (Test-Path -LiteralPath (Join-Path $desktopShellRoot 'package.json') -PathType Leaf)) {
    throw "Desktop Shell project not found: $desktopShellRoot"
}
foreach ($frontendRoot in @($animationStudioRoot, $desktopShellRoot)) {
    foreach ($requiredFile in @('package.json', 'package-lock.json')) {
        if (-not (Test-Path -LiteralPath (Join-Path $frontendRoot $requiredFile) -PathType Leaf)) {
            throw "Locked frontend dependency file not found: $(Join-Path $frontendRoot $requiredFile)"
        }
    }
}
$storeUri = $null
if (-not [System.Uri]::TryCreate($StoreOrigin, [System.UriKind]::Absolute, [ref]$storeUri) -or $storeUri.Scheme -ne 'https' -or -not [string]::IsNullOrEmpty($storeUri.UserInfo) -or $storeUri.AbsolutePath -ne '/' -or -not [string]::IsNullOrEmpty($storeUri.Query) -or -not [string]::IsNullOrEmpty($storeUri.Fragment)) {
    throw 'StoreOrigin must be an HTTPS origin root without credentials, path, query, or fragment.'
}
$StoreOrigin = $storeUri.GetLeftPart([System.UriPartial]::Authority)

New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
Remove-Item -LiteralPath $bundle -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $desktopShellPackageOutput -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $godotExportProject -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $godotPckHostProject -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $zipPath,$manifestPath,$godotExportLog -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path (Join-Path $bundle 'bin') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $bundle "bin\windows\$Arch") | Out-Null
$coreFontBundleDir = Join-Path $bundle 'fonts'
New-Item -ItemType Directory -Force -Path $coreFontBundleDir | Out-Null
Copy-Item -LiteralPath $coreFontSource -Destination (Join-Path $coreFontBundleDir 'NotoSansThai-VF.ttf') -Force
Copy-Item -LiteralPath $coreFontLicenseSource -Destination (Join-Path $coreFontBundleDir 'OFL-NotoSansThai.txt') -Force
$starterBundleDir = Join-Path $bundle 'starter'
New-Item -ItemType Directory -Force -Path $starterBundleDir | Out-Null
$starterBundlePath = Join-Path $starterBundleDir $starterPackageFilename
Copy-Item -LiteralPath $StarterPackagePath -Destination $starterBundlePath -Force
$starterHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $starterBundlePath).Hash.ToLowerInvariant()
Write-Host "[OCP Release] Embedded Bible starter bundled: $starterBundlePath sha256=$starterHash"
$effectStarterBundlePath = Join-Path $starterBundleDir $effectStarterPackageFilename
Copy-Item -LiteralPath $EffectStarterPackagePath -Destination $effectStarterBundlePath -Force
$effectStarterHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $effectStarterBundlePath).Hash.ToLowerInvariant()
Write-Host "[OCP Release] Embedded Starter FX bundled: $effectStarterBundlePath sha256=$effectStarterHash"

function Write-CloudCandidateStage {
    param([string]$Stage, [ValidateSet('START','PASS','FAIL')][string]$State)
    if (-not $CloudManagedTrust) { return }
    $entry = [ordered]@{utc=[DateTime]::UtcNow.ToString('o'); source=$releaseSourceCommit; arch=$Arch; stage=$Stage; state=$State}
    [IO.File]::AppendAllText((Join-Path $OutputDirectory 'CANDIDATE-BUILD-STAGES.jsonl'), (($entry | ConvertTo-Json -Compress) + [Environment]::NewLine), [Text.UTF8Encoding]::new($false))
    Write-Host "[OCP Candidate] $State $Stage"
}

function Invoke-Checked {
    param([Parameter(Mandatory = $true)][scriptblock]$Command, [Parameter(Mandatory = $true)][string]$Label)
    Write-CloudCandidateStage -Stage $Label -State START
    try {
        & $Command
        if ($LASTEXITCODE -ne 0) { throw "$Label failed with exit code $LASTEXITCODE" }
        Write-CloudCandidateStage -Stage $Label -State PASS
    } catch {
        Write-CloudCandidateStage -Stage $Label -State FAIL
        throw
    }
}

function New-IsolatedGodotExportProject {
    param(
        [Parameter(Mandatory = $true)][string]$Source,
        [Parameter(Mandatory = $true)][string]$Destination
    )

    Remove-Item -LiteralPath $Destination -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null

    foreach ($directory in @('assets','bin','scenes','scripts','shaders','themes')) {
        $sourceDirectory = Join-Path $Source $directory
        if (Test-Path -LiteralPath $sourceDirectory -PathType Container) {
            Copy-Item -LiteralPath $sourceDirectory -Destination (Join-Path $Destination $directory) -Recurse -Force
        }
    }
    foreach ($file in @('project.godot','export_presets.cfg','ocp_runtime.gdextension','ocp_runtime.gdextension.uid')) {
        $sourceFile = Join-Path $Source $file
        if (-not (Test-Path -LiteralPath $sourceFile -PathType Leaf)) {
            throw "Godot export project is missing required file: $file"
        }
        Copy-Item -LiteralPath $sourceFile -Destination (Join-Path $Destination $file) -Force
    }

    Write-Host "[OCP Release] Isolated Godot export project ready: $Destination"
}

function Invoke-BoundedGodotArm64ExportNoPipes {
    param(
        [Parameter(Mandatory=$true)][string]$Executable,
        [Parameter(Mandatory=$true)][string]$ProjectPath,
        [Parameter(Mandatory=$true)][string]$Preset,
        [Parameter(Mandatory=$true)][string]$OutputPath,
        [Parameter(Mandatory=$true)][int]$TimeoutSeconds,
        [Parameter(Mandatory=$true)][string]$LogPath
    )
    $realExe=$Executable
    if($Executable.EndsWith('_console.exe',[StringComparison]::OrdinalIgnoreCase)){
        $candidate=$Executable.Substring(0,$Executable.Length-'_console.exe'.Length)+'.exe'
        if(Test-Path -LiteralPath $candidate -PathType Leaf){$realExe=$candidate}
    }
    $engineLog="$LogPath.godot.log"
    # A successful export must produce both files during this invocation.
    foreach ($previousOutput in @($engineLog, $OutputPath)) {
        if (Test-Path -LiteralPath $previousOutput -PathType Leaf) {
            Remove-Item -LiteralPath $previousOutput -Force
        }
    }
    $profileRoot=Join-Path (Split-Path -Parent $LogPath) ('.'+[IO.Path]::GetFileNameWithoutExtension($LogPath)+'-profile')
    Remove-Item -LiteralPath $profileRoot -Recurse -Force -ErrorAction SilentlyContinue
    $roaming=Join-Path $profileRoot 'Roaming'
    $local=Join-Path $profileRoot 'Local'
    New-Item -ItemType Directory -Force -Path $roaming,$local|Out-Null

    $info=[Diagnostics.ProcessStartInfo]::new($realExe)
    $info.WorkingDirectory=$repoRoot
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    # Critical Windows ARM64 safeguard: native Godot 4.7.1 can hang when its
    # stdout/stderr are redirected as .NET pipes. Keep them unredirected and
    # use the Godot --log-file facility for bounded evidence instead.
    $info.RedirectStandardOutput=$false
    $info.RedirectStandardError=$false
    $info.EnvironmentVariables['APPDATA']=$roaming
    $info.EnvironmentVariables['LOCALAPPDATA']=$local
    $args=@('--headless','--path',$ProjectPath,'--export-pack',$Preset,$OutputPath,'--log-file',$engineLog)
    $info.Arguments=(($args|ForEach-Object{'"'+([string]$_).Replace('"','\"')+'"'}) -join ' ')

    $p = & (Join-Path $releaseRoot 'Start-OcpGodotArm64Editor.ps1') -StartInfo $info
    if($null -eq $p){throw 'GODOT_ARM64_EXPORT_START_FAILED'}
    $id=$p.Id
    $timedOut=$false
    $exitCode=$null
    try{
        $timedOut=-not $p.WaitForExit($TimeoutSeconds*1000)
        if($timedOut){
            Write-Warning "Godot ARM64 editor export timed out after $TimeoutSeconds seconds (PID $id)."
            try{$p.Kill()}catch{}
            try{[void]$p.WaitForExit(3000)}catch{}
        }else{
            $exitCode=$p.ExitCode
        }
    }finally{$p.Dispose()}

    $engineText=if(Test-Path -LiteralPath $engineLog -PathType Leaf){
        [IO.File]::ReadAllText($engineLog)
    }else{''}
    $errorCount=[regex]::Matches($engineText,'(?im)^\s*(?:SCRIPT\s+)?ERROR:\s*').Count
    $completed=(-not $timedOut -and $exitCode -eq 0 -and $errorCount -eq 0 -and
        (Test-Path -LiteralPath $engineLog -PathType Leaf) -and
        (Test-Path -LiteralPath $OutputPath -PathType Leaf))
    $summary=@(
        "RequestedExecutable: $Executable",
        "TrackedExecutable: $realExe",
        "Project: $ProjectPath",
        "Preset: $Preset",
        "Output: $OutputPath",
        "EditorProfile: $profileRoot",
        "CaptureMode: GODOT_LOG_FILE_NO_REDIRECTED_PIPES",
        "EditorErrorCount: $errorCount",
        "TimedOut: $timedOut",
        "ExitCode: $(if($timedOut){'<timeout>'}else{$exitCode})",
        "PckPresent: $(Test-Path -LiteralPath $OutputPath -PathType Leaf)",
        '--- GODOT LOG ---',
        $engineText
    ) -join [Environment]::NewLine
    [IO.File]::WriteAllText($LogPath,$summary,[Text.UTF8Encoding]::new($false))
    return [pscustomobject]@{Completed=$completed;ExitCode=$exitCode;TimedOut=$timedOut;ErrorCount=$errorCount;LogPath=$LogPath}
}

function Invoke-BoundedGodotEditorExport {
    param(
        [Parameter(Mandatory = $true)][string]$Executable,
        [Parameter(Mandatory = $true)][string]$ProjectPath,
        [Parameter(Mandatory = $true)][string]$Preset,
        [Parameter(Mandatory = $true)][string]$OutputPath,
        [Parameter(Mandatory = $true)][int]$TimeoutSeconds,
        [Parameter(Mandatory = $true)][string]$LogPath
    )

    if ($Arch -eq 'arm64') {
        return Invoke-BoundedGodotArm64ExportNoPipes `
            -Executable $Executable -ProjectPath $ProjectPath `
            -Preset $Preset -OutputPath $OutputPath `
            -TimeoutSeconds $TimeoutSeconds -LogPath $LogPath
    }

    # On Windows the Godot *_console.exe wrapper can exit after spawning the
    # real GUI-subsystem engine. If stdout/stderr are redirected, the spawned
    # child keeps those pipe handles open and ReadToEndAsync().Result can block
    # forever even though WaitForExit() observed the wrapper exit. Track the
    # real engine directly when the paired executable exists so the timeout and
    # redirected-stream lifetime belong to the same process.
    $trackedExecutable = $Executable
    if ($Executable.EndsWith('_console.exe', [System.StringComparison]::OrdinalIgnoreCase)) {
        $candidate = $Executable.Substring(0, $Executable.Length - '_console.exe'.Length) + '.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $trackedExecutable = $candidate
        }
    }

    $info = [System.Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $trackedExecutable
    $info.WorkingDirectory = $repoRoot
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true

    # Godot editor export is intentionally isolated from the interactive user's
    # editor profile. A corrupt/stale editor cache or theme/settings file under
    # %APPDATA% can stall even an empty headless project before filesystem scan.
    # PCK export itself does not need the user's editor profile, so give every
    # release export a fresh per-run APPDATA/LOCALAPPDATA sandbox.
    $profileRoot = Join-Path (Split-Path -Parent $LogPath) ('.' + [System.IO.Path]::GetFileNameWithoutExtension($LogPath) + '-profile')
    Remove-Item -LiteralPath $profileRoot -Recurse -Force -ErrorAction SilentlyContinue
    $profileRoaming = Join-Path $profileRoot 'Roaming'
    $profileLocal = Join-Path $profileRoot 'Local'
    New-Item -ItemType Directory -Force -Path $profileRoaming, $profileLocal | Out-Null
    $info.EnvironmentVariables['APPDATA'] = $profileRoaming
    $info.EnvironmentVariables['LOCALAPPDATA'] = $profileLocal

    # --recovery-mode suppresses GDExtension class registration: Godot can
    # produce a compiled PCK while reporting missing OcpRuntimeBridge classes.
    # The isolated editor profile above makes recovery mode unnecessary here.
    $args = @('--headless','--path',$ProjectPath,'--export-pack',$Preset,$OutputPath)
    $info.Arguments = (($args | ForEach-Object { '"' + ([string]$_).Replace('"', '\"') + '"' }) -join ' ')

    $process = [System.Diagnostics.Process]::Start($info)
    if ($null -eq $process) {
        throw 'Could not start Godot export process.'
    }
    $stdoutTask = $process.StandardOutput.ReadToEndAsync()
    $stderrTask = $process.StandardError.ReadToEndAsync()

    $timedOut = -not $process.WaitForExit($TimeoutSeconds * 1000)
    if ($timedOut) {
        Write-Warning "Godot editor export exceeded ${TimeoutSeconds}s; terminating PID $($process.Id) and evaluating local-only fallback policy."

        # Prefer the Process API first so this still works when taskkill behaves
        # differently under redirected/non-interactive release shells. Then use
        # taskkill /T as a best-effort tree cleanup for any Godot child process.
        try {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        }
        catch { }

        $taskkill = Join-Path $env:SystemRoot 'System32\taskkill.exe'
        try {
            $kill = Start-Process -FilePath $taskkill `
                -ArgumentList @('/PID', [string]$process.Id, '/T', '/F') `
                -WindowStyle Hidden `
                -Wait `
                -PassThru
            [void]$kill.ExitCode
        }
        catch { }

        try { [void]$process.WaitForExit(3000) } catch { }
    }

    # Never block indefinitely on redirected pipe readers after a timed-out
    # editor export. If a descendant inherited the pipe handle, Result would
    # otherwise hang the build even after the tracked editor process was killed.
    $stdout = ''
    $stderr = ''
    if ($stdoutTask.Wait(2000)) {
        try { $stdout = [string]$stdoutTask.Result } catch { }
    }
    if ($stderrTask.Wait(2000)) {
        try { $stderr = [string]$stderrTask.Result } catch { }
    }

    # Some Windows Godot builds detach a GUI engine process even when the
    # directly-started executable has already exited. That detached process
    # inherits the redirected handles and can survive the bounded export.
    # Clean up only export processes for this exact isolated project.
    if (-not $stdoutTask.IsCompleted -or -not $stderrTask.IsCompleted) {
        $projectNeedle = [System.IO.Path]::GetFullPath($ProjectPath)
        $remainingExporters = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object {
            $commandLine = [string]$_.CommandLine
            $exePath = [string]$_.ExecutablePath
            -not [string]::IsNullOrWhiteSpace($commandLine) -and
                -not [string]::IsNullOrWhiteSpace($exePath) -and
                [System.IO.Path]::GetFullPath($exePath).Equals([System.IO.Path]::GetFullPath($trackedExecutable), [System.StringComparison]::OrdinalIgnoreCase) -and
                $commandLine.IndexOf($projectNeedle, [System.StringComparison]::OrdinalIgnoreCase) -ge 0 -and
                $commandLine.IndexOf('--export-pack', [System.StringComparison]::OrdinalIgnoreCase) -ge 0
        })
        foreach ($exporter in $remainingExporters) {
            Stop-Process -Id ([int]$exporter.ProcessId) -Force -ErrorAction SilentlyContinue
        }
        if ($remainingExporters.Count -gt 0) {
            Write-Warning "Cleaned $($remainingExporters.Count) detached Godot export process(es) for the isolated project."
        }
    }
    $streamsComplete = $stdoutTask.IsCompleted -and $stderrTask.IsCompleted
    $editorErrors = [regex]::Matches(($stdout + [Environment]::NewLine + $stderr), '(?im)^\s*(?:SCRIPT\s+)?ERROR:\s*').Count
    $logText = @(
        "RequestedExecutable: $Executable",
        "TrackedExecutable: $trackedExecutable",
        "Project: $ProjectPath",
        "Preset: $Preset",
        "Output: $OutputPath",
        "EditorProfile: $profileRoot",
        "EditorErrorCount: $editorErrors",
        "OutputStreamsComplete: $streamsComplete",
        "TimedOut: $timedOut",
        "ExitCode: $(if ($timedOut) { '<timeout>' } else { $process.ExitCode })",
        '',
        '--- STDOUT ---',
        $stdout,
        '',
        '--- STDERR ---',
        $stderr
    ) -join [Environment]::NewLine
    [System.IO.File]::WriteAllText($LogPath, $logText, [System.Text.UTF8Encoding]::new($false))

    if ($timedOut) {
        return [pscustomobject]@{ Completed = $false; ExitCode = $null; TimedOut = $true; ErrorCount = $editorErrors; LogPath = $LogPath }
    }
    return [pscustomobject]@{ Completed = ($process.ExitCode -eq 0 -and $editorErrors -eq 0 -and $streamsComplete); ExitCode = $process.ExitCode; TimedOut = $false; ErrorCount = $editorErrors; LogPath = $LogPath }
}

function New-GodotPckHostProject {
    param([Parameter(Mandatory = $true)][string]$Destination)
    Remove-Item -LiteralPath $Destination -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    $content = '[application]' + "`r`n" + 'config/name="OCP Local PCK Host"' + "`r`n"
    [System.IO.File]::WriteAllText((Join-Path $Destination 'project.godot'), $content, [System.Text.UTF8Encoding]::new($false))
}

function Invoke-LocalSourcePckFallback {
    param([Parameter(Mandatory = $true)][string]$OutputPath)

    if ($Version -notmatch '-local\.') {
        throw "Godot editor export failed and raw-source PCK fallback is forbidden for publishable version '$Version'. Use a working Godot editor/export host."
    }
    if (-not (Test-Path -LiteralPath $localPckPacker -PathType Leaf)) {
        throw "Local PCK fallback helper is missing: $localPckPacker"
    }

    Write-Warning 'Using LOCAL-ONLY raw GDScript PCK fallback. This artifact is not publishable.'
    New-GodotPckHostProject -Destination $godotPckHostProject
    & $buildGodotCli --headless --path $godotPckHostProject --script $localPckPacker -- $godotProject $OutputPath
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $OutputPath -PathType Leaf)) {
        throw "Local PCK fallback failed with exit code $LASTEXITCODE."
    }
}

$releasePreflight = Join-Path $releaseRoot 'Test-OcpWindowsReleasePreflight.ps1'
if (-not (Test-Path -LiteralPath $releasePreflight -PathType Leaf)) {
    throw "Release preflight helper is missing: $releasePreflight"
}
& $releasePreflight `
    -Version $Version `
    -Arch $Arch `
    -BuildGodotExe $buildGodotCli `
    -RuntimeGodotExe $runtimeGodotResolved `
    -StarterPackagePath $StarterPackagePath `
    -EffectStarterPackagePath $EffectStarterPackagePath

# A Windows ARM64 host can report a valid Godot binary/PE architecture yet
# fail to initialize even a minimal headless editor. Detect that failure before
# spending time on Cargo/Electron, without disabling antivirus or reusing a QA PCK.
if ($Arch -eq 'arm64' -and $enforceCommittedSource) {
    & (Join-Path $releaseRoot 'Test-OcpGodotEditorReadiness.ps1') `
        -GodotExe $buildGodotCli `
        -EvidenceDirectory (Join-Path $OutputDirectory '.godot-editor-readiness') `
        -TimeoutSeconds 90
}

Push-Location $animationStudioRoot
try {
    Invoke-Checked { npm ci } 'install Animation Studio dependencies'
}
finally {
    Pop-Location
}

Push-Location $desktopShellRoot
try {
    Invoke-Checked { npm ci } 'install Desktop Shell dependencies'
}
finally {
    Pop-Location
}

Push-Location $repoRoot
try {
    Invoke-Checked { rustup target add $targetTriple } 'install Rust target'
    if ($buildHostTriple -ne $targetTriple) {
        Invoke-Checked { rustup target add $buildHostTriple } 'install editor-host Rust target'
    }
    # Electron Studio uses six native tools (both architectures), while its
    # static extraResources paths are rooted at this worktree's target folder.
    # Building only the signer leaves Test Host/Worker absent and electron-builder
    # silently skips them. Stage verified links or copies when Cargo outputs live in a shared
    # target cache, including when the cache and worktree are on different drives.
    $toolTriples = @('x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc')
    $packagingTools = @('ocp-package-signer', 'ocp-skill-test-host', 'ocp-skill-worker')
    $defaultCargoOutputRoot = Join-Path $repoRoot 'target'
    foreach ($toolTriple in $toolTriples) {
        Invoke-Checked { rustup target add $toolTriple } "install Rust tool target $toolTriple"
        Invoke-Checked {
            cargo build --release --target $toolTriple -p ocp-package-signer -p ocp-skill-test-host -p ocp-skill-worker
        } "build Electron Studio native tools $toolTriple"
        foreach ($toolName in $packagingTools) {
            $toolFile = "$toolName.exe"
            $builtPath = Join-Path $cargoOutputRoot "$toolTriple\release\$toolFile"
            if (-not (Test-Path -LiteralPath $builtPath -PathType Leaf)) {
                throw "Electron Studio native tool build succeeded without output: $builtPath"
            }
            $packagingPath = Join-Path $defaultCargoOutputRoot "$toolTriple\release\$toolFile"
            Stage-OcpStudioNativeTool -BuiltPath $builtPath -PackagingPath $packagingPath
        }
    }
    # Production entry point never invokes a private QA Cargo helper.
    Invoke-Checked { & (Join-Path $runtimeRoot 'build.ps1') -Profile release -Arch $Arch -StoreBasicTrust:$StoreBasicTrust } 'build runtime GDExtension'
    if ($buildHostArch -ne $Arch) {
        Invoke-Checked { & (Join-Path $runtimeRoot 'build.ps1') -Profile release -Arch $buildHostArch -StoreBasicTrust:$StoreBasicTrust } 'build editor-host GDExtension'
    }
    Invoke-Checked { cargo build --release --target $targetTriple -p ocp-kernel } 'build kernel'
    Invoke-Checked { cargo build --release --target $targetTriple -p ocp-skill-worker } 'build Skill worker'
    if ($Arch -eq 'x86_64') {
        # Preserve the physically accepted x64 launcher optimization profile.
        Invoke-Checked {
            cargo rustc --release --target x86_64-pc-windows-msvc -p ocp-launcher --bin ocp-launcher -- -C opt-level=1
        } 'build x64 native launcher at QA-accepted opt-level=1'
    } else {
        Invoke-Checked { cargo build --release --target aarch64-pc-windows-msvc -p ocp-launcher } 'build native launcher'
    }
    Invoke-Checked { cargo build --release --target $targetTriple -p ocp-release-core --bin ocp-release-check } 'build Rust updater'
    Invoke-Checked { cargo build --release --target $targetTriple --manifest-path (Join-Path $repoRoot 'spike\native-companion-window\Cargo.toml') } 'build native host'

    $electronArchFlag = if ($Arch -eq 'arm64') { '--arm64' } else { '--x64' }
    $studioSkillEnv = @(
        'VITE_SKILL_STUDIO_MODE',
        'VITE_SKILL_STUDIO_BETA_PUBLISHERS',
        'VITE_SKILL_STUDIO_CLOUD',
        'VITE_OCP_CLOUD_API_URL',
        'VITE_SUPABASE_URL',
        'VITE_SUPABASE_ANON_KEY',
        'VITE_OCP_CREATOR_PORTAL_URL',
        'VITE_OCP_STUDIO_WIZARD_DEFAULT',
        'VITE_OCP_STUDIO_WIZARD_PREVIEW'
    )
    $studioSkillEnvPrevious = @{}
    foreach ($name in $studioSkillEnv) {
        $studioSkillEnvPrevious[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
    }

    Push-Location $desktopShellRoot
    try {
        $env:VITE_OCP_CLOUD_API_URL = [string]$productionCloudConfig.cloudApiUrl
        $env:VITE_SUPABASE_URL = [string]$productionCloudConfig.supabaseUrl
        $env:VITE_SUPABASE_ANON_KEY = [string]$productionCloudConfig.publishableKey
        # Clear any inherited portal; the post-build scan rejects staging dotenv leakage.
        [Environment]::SetEnvironmentVariable('VITE_OCP_CREATOR_PORTAL_URL', '', 'Process')
        # DEV/Staging Wizard rollout is opt-in at the managed DEV entrypoint.
        # Production retains Classic until the separate Portal rollout is approved.
        $env:VITE_OCP_STUDIO_WIZARD_DEFAULT = 'false'
        $env:VITE_OCP_STUDIO_WIZARD_PREVIEW = 'false'
        if ($StagingTrust) {
            $env:VITE_SKILL_STUDIO_MODE = 'beta'
            $env:VITE_SKILL_STUDIO_BETA_PUBLISHERS = 'ocp.official'
            $env:VITE_SKILL_STUDIO_CLOUD = 'true'
            Write-Host '[OCP Release] Studio Skill Cloud publication enabled for staging beta publisher ocp.official'
        }
        $previousNodeOptions = [Environment]::GetEnvironmentVariable('NODE_OPTIONS', 'Process')
        try {
            if ($Arch -eq 'arm64' -and $env:OCP_ARM64_SYSTEM_DRIVES -eq '1') {
                $vitePreload = (Join-Path $releaseRoot 'vite-local-build.cjs').Replace('\', '/')
                $env:NODE_OPTIONS = ('{0} --require "{1}"' -f $previousNodeOptions, $vitePreload).Trim()
            }
            Invoke-Checked { npm run build } 'build Electron Desktop Shell'
            Assert-OcpProductionStudioBundle -DistPath (Join-Path $animationStudioRoot 'dist') -Config $productionCloudConfig
        }
        finally {
            [Environment]::SetEnvironmentVariable('NODE_OPTIONS', $previousNodeOptions, 'Process')
        }
        $electronBuilderCmd = Join-Path $desktopShellRoot 'node_modules\.bin\electron-builder.cmd'
        if (-not (Test-Path -LiteralPath $electronBuilderCmd -PathType Leaf)) {
            throw "Pinned electron-builder command was not installed: $electronBuilderCmd"
        }
        # Prefer a verified, lockfile-pinned Electron archive. The normal builder
        # download path remains available on a cache miss; integrity errors stop.
        $electronTargetArch = if ($Arch -eq 'arm64') { 'arm64' } else { 'x64' }
        $electronZip = @(& node (Join-Path $releaseRoot 'resolve-electron-cache.mjs') $desktopShellRoot $electronTargetArch)
        if ($LASTEXITCODE -ne 0) { throw 'Electron cache verification failed.' }
        if ($electronZip.Count -gt 1) { throw 'Unexpected Electron cache resolver output.' }
        $electronDistArgs = @()
        if ($electronZip.Count -eq 1) {
            $electronDistArgs = @('--config.electronDist=' + [string]$electronZip[0])
            Write-Host ('[OCP Release] Verified local Electron distribution: ' + $electronZip[0])
        } else {
            Write-Host '[OCP Release] Electron cache miss; using normal electron-builder download configuration.'
        }
        Write-Host "[OCP Release] Electron package arch=$Arch flag=$electronArchFlag output=$desktopShellPackageOutput"
        $electronBuilderCommand = $electronBuilderCmd
        $electronBuilderPrefix = @()
        if ($Arch -eq 'arm64' -and $env:OCP_ARM64_SYSTEM_DRIVES -eq '1') {
            $electronBuilderCli = Join-Path $desktopShellRoot 'node_modules\electron-builder\cli.js'
            $electronCollectorPreload = Join-Path $releaseRoot 'electron-local-npm.cjs'
            $electronBuilderCommand = 'node'
            $electronBuilderPrefix = @('--require', $electronCollectorPreload, $electronBuilderCli)
        }
        Invoke-Checked {
            & $electronBuilderCommand @electronBuilderPrefix --win --dir $electronArchFlag --publish never @electronDistArgs `
                "--config.directories.output=$desktopShellPackageOutput" `
                "--config.extraMetadata.version=$Version"
        } 'package Electron Desktop Shell'
    }
    finally {
        foreach ($name in $studioSkillEnv) {
            $previous = $studioSkillEnvPrevious[$name]
            if ($null -eq $previous) {
                Remove-Item -Path "Env:$name" -ErrorAction SilentlyContinue
            }
            else {
                [Environment]::SetEnvironmentVariable($name, [string]$previous, 'Process')
            }
        }
        Pop-Location
    }
    $desktopShellPackage = Get-ChildItem -LiteralPath $desktopShellPackageOutput -Directory | Where-Object {
        $_.Name -like 'win*-unpacked'
    } | Select-Object -First 1
    if ($null -eq $desktopShellPackage -or -not (Test-Path -LiteralPath (Join-Path $desktopShellPackage.FullName 'OCP.exe') -PathType Leaf)) {
        throw "Electron Desktop Shell package was not produced under: $desktopShellPackageOutput"
    }

    Write-CloudCandidateStage -Stage 'Godot PCK export and verification' -State START
    $pckPath = Join-Path $bundle 'ocp-runtime.pck'
    $exportPreset = "Windows Portable PCK $Arch"
    $pckMode = 'editor-export'
    New-IsolatedGodotExportProject -Source $godotProject -Destination $godotExportProject
    $exportResult = Invoke-BoundedGodotEditorExport `
        -Executable $buildGodotCli `
        -ProjectPath $godotExportProject `
        -Preset $exportPreset `
        -OutputPath $pckPath `
        -TimeoutSeconds $GodotExportTimeoutSeconds `
        -LogPath $godotExportLog
    if (-not $exportResult.Completed -or -not (Test-Path -LiteralPath $pckPath -PathType Leaf)) {
        throw "Production requires a fresh successful editor PCK export; diagnostic: $($exportResult.LogPath)"
    }

    if (-not (Test-Path -LiteralPath $pckPath -PathType Leaf)) {
        throw "Godot PCK was not produced: $pckPath"
    }
    if (-not (Test-Path -LiteralPath $pckVerifier -PathType Leaf)) {
        throw "PCK verification helper is missing: $pckVerifier"
    }
    # RC7+ includes the taskbar branding regression fix. Packaging must fail
    # if the imported OCP PNG texture is missing from the compiled PCK.
    $requireBranding = $false
    if ($Version -match '^0\.1\.0-s9rc\.([0-9]+)$') {
        $requireBranding = [int]$Matches[1] -ge 7
    }
    $pckVerification = if ($pckMode -eq 'editor-export') {
        & $pckVerifier -GodotExe $buildGodotCli -PckPath $pckPath -RequirePublishable -RequireBranding:$requireBranding
    }
    else {
        & $pckVerifier -GodotExe $buildGodotCli -PckPath $pckPath
    }
    $pckContentVerified = $null -ne $pckVerification -and $pckVerification.Publishable -eq $true
    if ($pckMode -eq 'editor-export' -and -not $pckContentVerified) {
        throw 'Godot editor export did not pass compiled-PCK content verification.'
    }
    Write-Host "[OCP Release] PCK ready mode=$pckMode verified=$pckContentVerified bytes=$((Get-Item -LiteralPath $pckPath).Length)"
    if ($CloudManagedTrust -and ($pckMode -ne 'editor-export' -or -not $pckContentVerified)) { throw 'Cloud candidate requires a verified compiled editor PCK; raw-source fallback is not acceptable for release QA.' }
    Write-CloudCandidateStage -Stage 'Godot PCK export and verification' -State PASS
    Write-CloudCandidateStage -Stage 'Portable payload staging' -State START

    & (Join-Path $releaseRoot 'Prepare-OcpWindowsRuntime.ps1') `
        -SourceExecutable $runtimeGodotResolved `
        -DestinationExecutable (Join-Path $bundle 'ocp-runtime.exe') | Out-Null
    Copy-Item -LiteralPath (Join-Path $cargoOutputRoot "$targetTriple\release\ocp-kernel.exe") -Destination (Join-Path $bundle 'bin\ocp-kernel.exe') -Force
    Copy-Item -LiteralPath (Join-Path $cargoOutputRoot "$targetTriple\release\ocp-skill-worker.exe") -Destination (Join-Path $bundle 'bin\ocp-skill-worker.exe') -Force
    Copy-Item -LiteralPath (Join-Path $cargoOutputRoot "$targetTriple\release\ocp-launcher.exe") -Destination (Join-Path $bundle 'ocp-launcher.exe') -Force
    Copy-Item -LiteralPath (Join-Path $cargoOutputRoot "$targetTriple\release\ocp-release-check.exe") -Destination (Join-Path $bundle 'bin\ocp-release-check.exe') -Force
    Copy-Item -LiteralPath (Join-Path $nativeHostCargoOutputRoot "$targetTriple\release\ocp-native-companion-window-spike.exe") -Destination (Join-Path $bundle 'bin\ocp-native-companion-window.exe') -Force
    if ($localQaBuild) {
        $isolatedBundleDll = Join-Path $bundle "bin\windows\$Arch\ocp_desktop_runtime_ext.dll"
        if (-not (Test-Path -LiteralPath $isolatedBundleDll -PathType Leaf)) {
            throw "Local QA packaged Runtime bridge missing: $isolatedBundleDll"
        }
    } else {
        Copy-Item -LiteralPath (Join-Path $godotProject "bin\windows\$Arch\ocp_desktop_runtime_ext.dll") -Destination (Join-Path $bundle "bin\windows\$Arch\ocp_desktop_runtime_ext.dll") -Force
    }
    $desktopShellBundle = Join-Path $bundle 'desktop-shell'
    New-Item -ItemType Directory -Force -Path $desktopShellBundle | Out-Null
    Copy-Item -Path (Join-Path $desktopShellPackage.FullName '*') -Destination $desktopShellBundle -Recurse -Force
    if (-not (Test-Path -LiteralPath (Join-Path $desktopShellBundle 'OCP.exe') -PathType Leaf)) {
        throw 'Packaged Desktop Shell is missing OCP.exe after bundle copy.'
    }
    if ($Arch -in @('arm64', 'x86_64')) {
        # Chromium's architecture-matching ANGLE build is bundled with the Desktop
        # Shell. The same native D3D11 ES3 driver was verified using a
        # transparent Godot 4.7.1 window on Qualcomm Adreno / Win11 ARM64.
        # Godot's runtime searches beside ocp-runtime.exe for these DLLs.
        foreach ($angleDll in @('libEGL.dll', 'libGLESv2.dll')) {
            $source = Join-Path $desktopShellBundle $angleDll
            if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
                throw "Windows runtime requires ANGLE library: $source"
            }
            if ((Get-WindowsPeArchitecture -Executable $source) -ne $Arch) {
                throw ('ANGLE architecture mismatch: ' + $source)
            }
            Copy-Item -LiteralPath $source -Destination (Join-Path $bundle $angleDll) -Force
        }
        Write-Host '[OCP Release] Windows ANGLE/D3D11 renderer libraries staged next to ocp-runtime.exe'
    }
    Remove-Item -LiteralPath $desktopShellPackageOutput -Recurse -Force -ErrorAction SilentlyContinue
    Copy-Item -LiteralPath (Join-Path $releaseRoot 'Start-OCP.ps1') -Destination (Join-Path $bundle 'Start-OCP.ps1') -Force
    Copy-Item -LiteralPath (Join-Path $releaseRoot 'Apply-OcpUpdate.ps1') -Destination (Join-Path $bundle 'Apply-OcpUpdate.ps1') -Force

    $commit = (& git -C $repoRoot rev-parse HEAD | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $commit -cne $releaseSourceCommit) {
        throw 'Release source commit changed during build; refusing to label mixed binaries.'
    }
    if ($enforceCommittedSource) {
        $postBuildChanges = @(& git -C $repoRoot status --porcelain --untracked-files=normal)
        if ($LASTEXITCODE -ne 0 -or $postBuildChanges.Count -gt 0) {
            throw 'Release source tree changed during build; refusing to label uncommitted binaries.'
        }
    }
    # Bind the actual packaged bytes, not just a source commit label. This
    # catches stale EXE/PCK/native-DLL mixtures before installer promotion.
    $payloadPaths = @(
        'Start-OCP.ps1', 'ocp-launcher.exe', 'ocp-runtime.exe', 'ocp-runtime.pck', 'libEGL.dll', 'libGLESv2.dll',
        'bin\ocp-native-companion-window.exe', 'bin\ocp-kernel.exe',
        'bin\ocp-skill-worker.exe', 'desktop-shell\OCP.exe',
        "bin\windows\$Arch\ocp_desktop_runtime_ext.dll"
    )
    $payloadSha256 = [ordered]@{}
    foreach ($relativePayloadPath in $payloadPaths) {
        $absolutePayloadPath = Join-Path $bundle $relativePayloadPath
        if (-not (Test-Path -LiteralPath $absolutePayloadPath -PathType Leaf)) {
            throw "Release payload hash input missing: $relativePayloadPath"
        }
        $payloadSha256[$relativePayloadPath] = (Get-FileHash -LiteralPath $absolutePayloadPath -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $isLocalSourceFallback = ($pckMode -eq 'source-fallback-local')
    # Every -local.* version is a development artifact regardless of whether
    # the editor export succeeded. Never publish local QA through stable.
    $isLocalDevQa = $localQaBuild
    $buildInfo = [ordered]@{
        product = 'Open Companion Platform'
        version = $Version
        platform = 'windows'
        architecture = $Arch
        runtimeRenderDriver = 'opengl3_angle'
        commit = $commit
        format = 'portable-desktop'
        storeOrigin = $StoreOrigin
        movementTransport = $MovementTransport
        # QA profile only until physical acceptance on the exact x64 artifact.
        snapshotIo = if ($CloudManagedTrust -and $Arch -eq 'x86_64') { 'async-v1' } else { 'sync' }
        payloadSha256 = $payloadSha256
        storeTrustMode = if ($CloudManagedTrust) { 'cloud-managed-strict-candidate' } elseif ($StoreBasicTrust) { 'store-basic-signed-revocation-advisory' } else { 'strict-signed-freshness' }
        marketplaceTrustRootKeyId = if ($CloudManagedTrust) { [string]$candidatePin.keyId } else { '' }
        marketplaceTrustMinSequence = if ($CloudManagedTrust) { $MarketplaceTrustMinSequence } else { 0 }
        desktopShell = 'desktop-shell/OCP.exe'
        embeddedStarter = 'starter/character.bible-1.0.1.ocp'
        embeddedStarterSha256 = $starterHash
        embeddedEffectStarter = 'starter/effect.starter-neon-1.0.0.ocp'
        embeddedEffectStarterSha256 = $effectStarterHash
        pckMode = $pckMode
        pckContentVerified = $pckContentVerified
        pckEditorExportSourceCommit = if ($preExportedPck) { $exportSha } else { $commit }
        pckEditorExportEvidenceSha256 = if ($preExportedPck) { (Get-FileHash -LiteralPath $PreExportedPckReceiptPath -Algorithm SHA256).Hash } else { '' }
        pckEditorExportMethod = if ($preExportedPck) { if ($crossHostQa) { 'qa-cross-host-hash-attested' } else { 'qa-active-session-attested' } } elseif ($isLocalSourceFallback) { 'source-fallback-local' } else { 'direct-editor' }
        publishable = (-not $isLocalDevQa -and -not $AgentNativeApprovalQa -and -not $preExportedPck -and -not $isLocalSourceFallback -and $pckMode -eq 'editor-export' -and $pckContentVerified)
        qaOnly = [bool]($isLocalDevQa -or $AgentNativeApprovalQa -or $preExportedPck -or $isLocalSourceFallback)
        qaFeatureSet = if ($AgentNativeApprovalQa) {
            @('kernel/agent-task-preview','launcher/agent-native-approval','email/mock-only')
        } else { @() }
        realEmailExecutor = 'disabled'
        physicalConsentAccepted = $false
    }
    if ($previewConfigured) {
        $buildInfo['updatePreviewManifestUrl'] = $PreviewUpdateManifestUrl
        $buildInfo['updatePreviewKeyId'] = $PreviewUpdateKeyId
        $buildInfo['updatePreviewPublicKeyBase64'] = $PreviewUpdatePublicKeyBase64
        # Fresh RC installs default to Preview; persisted user channel choices
        # are not overwritten when the user upgrades.
        $buildInfo['defaultUpdateChannel'] = 'preview'
        $buildInfo['automaticUpdateChecks'] = [bool]$EnablePreviewAutomaticChecks
        $buildInfo['stableUpdateTrustReady'] = $false
    }
    $buildInfo = $buildInfo | ConvertTo-Json -Depth 8
    $utf8 = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText((Join-Path $bundle 'BUILD-INFO.json'), $buildInfo, $utf8)
    # Bind acceptance to the exact bytes that were packaged. Refuse a
    # publishable bundle if any PCK/EXE/DLL differs from its manifest hash.
    if (-not $isLocalDevQa -and -not $AgentNativeApprovalQa -and -not $preExportedPck -and -not $isLocalSourceFallback) {
        & (Join-Path $releaseRoot 'Verify-OcpMovementReleaseBundle.ps1') `
            -BundlePath $bundle -ExpectedCommit $commit -ExpectedTransport $MovementTransport | Out-Null
        Write-Host '[OCP Release] Movement transport and binary identity verified against BUILD-INFO.'
    }
    if ($preExportedPck) {
        [System.IO.File]::WriteAllText((Join-Path $bundle 'QA-DO-NOT-DEPLOY.txt'), 'QA-only active-session editor PCK import. Not independently signed for production.', $utf8)
    }
    if ($isLocalDevQa -and -not $isLocalSourceFallback) {
        [System.IO.File]::WriteAllText((Join-Path $bundle 'QA-DO-NOT-DEPLOY.txt'), 'OCP LOCAL DEVELOPMENT QA — NOT FOR DISTRIBUTION OR PRODUCTION. Editor export is not production authorization.', $utf8)
    }
    if ($isLocalSourceFallback) {
        [System.IO.File]::WriteAllText((Join-Path $bundle 'QA-DO-NOT-DEPLOY.txt'), @'
OCP LOCAL DEVELOPMENT QA — NOT FOR DISTRIBUTION OR PRODUCTION.
This PCK contains raw GDScript because Godot editor export did not complete.
Do not promote this ZIP, publish a GitHub Release, or install it over production.
Run only for local Windows ARM64 voice regression with user consent.
'@, $utf8)
    }
    if ($AgentNativeApprovalQa) {
        [System.IO.File]::WriteAllText((Join-Path $bundle 'QA-DO-NOT-DEPLOY.txt'), @'
OCP SPRINT 2 — EXPERIMENTAL NATIVE APPROVAL, QA ONLY
This bundle is NOT a production release, and MUST NOT be installed over local.65.
Run only from a disposable Windows profile on a test computer.
Feature activation is explicit: OCP_ENABLE_EXPERIMENTAL_NATIVE_APPROVAL=1.
Approvals may reach offline MOCK ONLY: @example.invalid; no SMTP, Gmail, Graph.
User-click Physical Acceptance is NOT performed by building this bundle.
The standalone Release/Publishable and installer validators reject QA artifacts.
'@, $utf8)
        $checksums = [ordered]@{
            schema = 'ocp.sprint2.qa-provenance/1'
            version = $Version
            architecture = $Arch
            featureKernel = 'agent-task-preview'
            featureLauncher = 'agent-native-approval'
            realMailExecutor = 'disabled'
            publishable = $false
            files = [ordered]@{}
        }
        foreach ($name in @('ocp-launcher.exe','bin/ocp-kernel.exe','ocp-runtime.pck','desktop-shell/OCP.exe','desktop-shell/resources/app.asar')) {
            $file = Join-Path $bundle $name
            $checksums.files[$name] = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        [System.IO.File]::WriteAllText(
            (Join-Path $bundle 'QA-PROVENANCE.json'), ($checksums | ConvertTo-Json -Depth 5), $utf8)
    }
    [System.IO.File]::WriteAllText(
        (Join-Path $bundle 'THIRD-PARTY-NOTICES.txt'),
        "This portable POC bundles Godot Engine 4.7.1 (MIT License).`r`nhttps://godotengine.org/license/`r`n`r`nNoto Sans Thai is bundled under the SIL Open Font License 1.1.`r`nSee fonts\OFL-NotoSansThai.txt.`r`n`r`nARM64 includes ANGLE D3D11 libraries from the packaged Chromium/Electron runtime.`r`nSee desktop-shell\LICENSES.chromium.html for third-party notices.`r`n",
        $utf8
    )

    if (-not (Test-Path -LiteralPath $pckPath -PathType Leaf)) {
        throw "Godot PCK was not produced: $pckPath"
    }
    Write-CloudCandidateStage -Stage 'Portable payload staging' -State PASS
    Write-CloudCandidateStage -Stage 'Portable ZIP and receipt' -State START
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $bundle,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )
    $zipArchive = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        # ZipArchive may preserve Windows separators when CreateFromDirectory is
        # called on Windows. Compare normalized archive names so validation is
        # portable and does not reject a ZIP that contains the required file.
        $normalizedEntries = @($zipArchive.Entries | ForEach-Object {
            [pscustomobject]@{ Entry = $_; Name = ($_.FullName -replace '\\', '/') }
        })
        if ($null -eq ($normalizedEntries | Where-Object Name -eq 'ocp-runtime.pck' | Select-Object -First 1)) {
            throw "Portable ZIP is missing ocp-runtime.pck"
        }
        if ($null -eq ($normalizedEntries | Where-Object Name -eq 'desktop-shell/OCP.exe' | Select-Object -First 1)) {
            throw "Portable ZIP is missing desktop-shell/OCP.exe"
        }
    }
    finally {
        $zipArchive.Dispose()
    }
    $artifact = Get-Item -LiteralPath $zipPath
    $sha256 = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($isLocalDevQa -or $AgentNativeApprovalQa -or $preExportedPck -or $isLocalSourceFallback) {
        # Any local QA/nonpublishable PCK must never emit a stable update channel or
        # GitHub download URL, even if the normal release path was requested.
        Remove-Item -LiteralPath $manifestPath -Force -ErrorAction SilentlyContinue
        $manifestPath = Join-Path $OutputDirectory 'QA-TRANSFER-ONLY.json'
        $manifest = [ordered]@{
            schema = if ($isLocalDevQa -or $isLocalSourceFallback) { 'ocp.local.qa-transfer/1' } elseif ($preExportedPck) { 'ocp.s9.qa-transfer/1' } else { 'ocp.sprint2.qa-transfer/1' }
            channel = 'qa-nonpublishable'
            version = $Version
            architecture = $Arch
            qaOnly = $true
            publishable = $false
            realMailExecutor = 'disabled'
            zipName = $artifactName
            zipSha256 = $sha256
        } | ConvertTo-Json -Depth 6
    } elseif ($Version.Contains('-')) {
        # A pre-release may be a publishable *candidate* package, but it is
        # not eligible for the signed stable auto-update feed. Emit a local
        # candidate receipt without a fabricated GitHub download URL.
        Remove-Item -LiteralPath $manifestPath -Force -ErrorAction SilentlyContinue
        $manifestPath = Join-Path $OutputDirectory 'RC-CANDIDATE-ONLY.json'
        $manifest = [ordered]@{
            schema = 'ocp.rc-candidate/1'
            channel = 'release-candidate'
            version = $Version
            architecture = $Arch
            publishableBundle = $true
            stableAutoUpdateEligible = $false
            zipName = $artifactName
            zipSha256 = $sha256
            zipSize = $artifact.Length
            sourceCommit = $commit
            movementTransport = $MovementTransport
        } | ConvertTo-Json -Depth 6
    } else {
        $tag = "v$Version"
        $manifest = [ordered]@{
        schema = 'ocp-update/1'
        channel = 'stable'
        version = $Version
        publishedAt = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
        releaseNotesUrl = "https://github.com/opencompanionplatform/ocp-releases/releases/tag/$tag"
        artifacts = @([ordered]@{
            platform = 'windows'
            arch = $Arch
            url = "https://github.com/opencompanionplatform/ocp-releases/releases/download/$tag/$artifactName"
            size = $artifact.Length
            sha256 = $sha256
        })
        } | ConvertTo-Json -Depth 6
    }
    [System.IO.File]::WriteAllText($manifestPath, $manifest, $utf8)

    Write-Host "artifactPath=$zipPath"
    Write-Host "manifestPath=$manifestPath"
    Write-Host "artifactName=$artifactName"
    Write-Host "sha256=$sha256"
    Write-CloudCandidateStage -Stage 'Portable ZIP and receipt' -State PASS
}
finally {
    Remove-Item -LiteralPath $godotExportProject -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $godotPckHostProject -Recurse -Force -ErrorAction SilentlyContinue
    Pop-Location
}
