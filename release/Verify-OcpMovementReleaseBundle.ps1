[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$BundlePath,
    [Parameter(Mandatory=$true)][ValidatePattern('^[a-fA-F0-9]{40}$')][string]$ExpectedCommit,
    [ValidateSet('file','udp')][string]$ExpectedTransport = 'udp'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($BundlePath)
$manifestPath = Join-Path $root 'BUILD-INFO.json'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "RELEASE_BUNDLE_INCOMPLETE: missing BUILD-INFO.json: $root"
}
$info = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
$failures = [System.Collections.Generic.List[string]]::new()
if ([string]$info.commit -ine $ExpectedCommit) { $failures.Add('source commit differs from expected') }
if ([string]$info.architecture -ceq 'x86_64' -and [string]$info.movementTransport -cne 'udp') { $failures.Add('x64 release movement transport must be udp') }
if ($info.PSObject.Properties.Name -notcontains 'movementTransport' -or
    [string]$info.movementTransport -cne $ExpectedTransport) {
    $failures.Add('movement transport does not match release acceptance configuration')
}
if ([string]$info.pckMode -cne 'editor-export' -or $info.pckContentVerified -ne $true) {
    $failures.Add('Godot PCK is not verified editor export')
}
if ($info.publishable -ne $true -or $info.qaOnly -ne $false) {
    $failures.Add('QA-only or non-publishable bundle')
}
if ([string]$info.format -cne 'portable-desktop') { $failures.Add('unexpected bundle format') }
if ([string]$info.architecture -cnotin @('x86_64','arm64')) { $failures.Add('unexpected architecture') }
if ($info.PSObject.Properties.Name -notcontains 'payloadSha256') { $failures.Add('missing bound payload SHA256 manifest') }
$mandatory = @(
    'Start-OCP.ps1', 'ocp-launcher.exe', 'ocp-runtime.exe', 'ocp-runtime.pck', 'libEGL.dll', 'libGLESv2.dll',
    'bin\ocp-native-companion-window.exe', 'bin\ocp-kernel.exe',
    'bin\ocp-skill-worker.exe', 'desktop-shell\OCP.exe',
    ('bin\windows\' + [string]$info.architecture + '\ocp_desktop_runtime_ext.dll')
)
foreach ($relative in $mandatory) {
    if (-not (Test-Path -LiteralPath (Join-Path $root $relative) -PathType Leaf)) {
        $failures.Add("missing required binary: $relative")
    }
}
if ($failures.Count -gt 0) {
    throw ("RELEASE_BUNDLE_REJECTED: " + ($failures -join '; '))
}
$hashes = [ordered]@{}
foreach ($relative in $mandatory) {
    $hash = (Get-FileHash -LiteralPath (Join-Path $root $relative) -Algorithm SHA256).Hash.ToLowerInvariant()
    $hashes[$relative] = $hash
    if ($info.PSObject.Properties.Name -notcontains 'payloadSha256' -or
        $info.payloadSha256.PSObject.Properties.Name -notcontains $relative) {
        $failures.Add("missing recorded SHA256: $relative")
        continue
    }
    if ([string]$info.payloadSha256.$relative -ine $hash) {
        $failures.Add("payload SHA256 mismatch: $relative")
    }
}
if ($failures.Count -gt 0) {
    throw ("RELEASE_BUNDLE_REJECTED: " + ($failures -join '; '))
}
$result = [pscustomobject]@{
    result = 'PASS_BUNDLE_CONTENT_ONLY'
    commit = [string]$info.commit
    transport = [string]$info.movementTransport
    version = [string]$info.version
    artifactHashes = $hashes
    physicalQa = 'NOT_VERIFIED'
    signing = 'NOT_VERIFIED'
}
$result | ConvertTo-Json -Depth 5
