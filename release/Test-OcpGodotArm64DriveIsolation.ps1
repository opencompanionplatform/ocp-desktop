# Optional on-device regression. Use an existing local ARM64 runtime build.
# Run with a disconnected drive already mapped. This test never changes mappings.
[CmdletBinding()]
param(
    [string]$GodotExe,
    [string]$EvidenceRoot = [IO.Path]::GetTempPath()
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$releaseRoot = $PSScriptRoot
$repoRoot = Split-Path -Parent $releaseRoot
$readiness = Join-Path $releaseRoot 'Test-OcpGodotEditorReadiness.ps1'
$builder = Join-Path $releaseRoot 'build_windows_portable.ps1'
$launcher = 'Start-OcpGodotArm64Editor.ps1'

# Load only the export functions, never the top-level package or release commands.
$tokens = $errors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile($builder, [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw $errors[0] }
foreach ($name in 'New-IsolatedGodotExportProject','Invoke-BoundedGodotArm64ExportNoPipes','Invoke-BoundedGodotEditorExport') {
    $fn = $ast.Find({param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name}, $false)
    if (!$fn) { throw "Missing export function $name" }
    . ([scriptblock]::Create($fn.Extent.Text))
}
$armExport = (Get-Command Invoke-BoundedGodotArm64ExportNoPipes).Definition
foreach ($stage in @([IO.File]::ReadAllText($readiness), $armExport)) {
    if (!$stage.Contains($launcher) -or $stage -match '\[.*?Process\]::Start\(') {
        throw 'Both ARM64 editor entry points must use the shared drive-aware launcher.'
    }
}
$helper = Join-Path $releaseRoot $launcher
if (!(Test-Path -LiteralPath $helper -PathType Leaf)) { throw 'Missing ARM64 editor launcher' }
if ([IO.File]::ReadAllText($helper) -match '(?i)Remove-SmbMapping|Remove-PSDrive|net(?:\.exe)?\s+use|Set-ExecutionPolicy') {
    throw 'The launcher must not change session mappings or execution policy.'
}
if (!$GodotExe) { Write-Host 'ARM64_EDITOR_LAUNCH_WIRING=PASS'; return }

$Arch = 'arm64'
$before = [IO.Directory]::GetLogicalDrives()
$work = Join-Path $EvidenceRoot ('OCP ARM64 editor ' + [guid]::NewGuid().ToString('N'))
$project = Join-Path $work 'export project'
$pack = Join-Path $work 'ocp-runtime.pck'
$log = Join-Path $work 'export.log'
Write-Host "ARM64_EDITOR_EVIDENCE=$work"
try {
    & $readiness -GodotExe $GodotExe -EvidenceDirectory (Join-Path $work 'readiness')
    New-IsolatedGodotExportProject -Source (Join-Path $repoRoot 'apps\desktop-runtime\godot') -Destination $project
    $result = Invoke-BoundedGodotEditorExport -Executable $GodotExe -ProjectPath $project -Preset 'Windows Portable PCK arm64' -OutputPath $pack -TimeoutSeconds 180 -LogPath $log
    if (!$result.Completed) { throw "ARM64 editor export failed. See $log" }
    $check = & (Join-Path $releaseRoot 'Test-OcpRuntimePck.ps1') -GodotExe $GodotExe -PckPath $pack -RequirePublishable
    if (!$check.Publishable) { throw 'Compiled PCK validation failed' }
} finally {
    if (Compare-Object $before ([IO.Directory]::GetLogicalDrives())) { throw 'Drive letters changed during build' }
}
Write-Host 'ARM64_EDITOR_READINESS_EXPORT_PCK=PASS'
