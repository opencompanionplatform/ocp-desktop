# Shared by Windows ARM64 editor readiness and PCK export. Godot queries
# volume labels even in headless mode. A disconnected drive can block that
# query for minutes. Never disconnect the user's drives or touch their profile.
[CmdletBinding()]
param([Parameter(Mandatory)][Diagnostics.ProcessStartInfo]$StartInfo)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# DriveType uses only the drive root. Do not read VolumeLabel, IsReady or
# FreeSpace here: they can trigger the same network access as the editor.
# A shell launched with the .cmd entry point already sees only system drives.
# Its children still need their own drive view.
if ($env:OCP_ARM64_SYSTEM_DRIVES -ne '1') {
    $network = [IO.DriveInfo]::GetDrives() | Where-Object { $_.DriveType -eq [IO.DriveType]::Network }
    if (!$network) { return [Diagnostics.Process]::Start($StartInfo) }
}

# The launcher is for local headless builds. Keep using the selected Godot
# executable, isolated APPDATA/LOCALAPPDATA and --log-file, with no pipes.
if ($StartInfo.UseShellExecute -or $StartInfo.RedirectStandardOutput -or
    $StartInfo.RedirectStandardError -or $StartInfo.RedirectStandardInput -or
    $StartInfo.Arguments -notmatch '^"--headless" "--path" ' -or
    $StartInfo.Arguments -notmatch ' "--(editor|export-pack)" ' -or
    $StartInfo.Arguments -notmatch ' "--log-file" ') {
    throw 'Expected a headless Godot editor launch with file logging.'
}
if ($StartInfo.FileName.EndsWith('_console.exe', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Use the native Godot editor executable beside the console wrapper for ARM64 drive isolation.'
}

if (!('Ocp.Build.Arm64LocalBuild' -as [type])) {
    Add-Type -TypeDefinition ([IO.File]::ReadAllText((Join-Path $PSScriptRoot 'OcpArm64Build.cs')))
}
Write-Host '[OCP Release] ARM64 Godot editor using system drives only (child process).'
return [Ocp.Build.Arm64LocalBuild]::Start($StartInfo)
