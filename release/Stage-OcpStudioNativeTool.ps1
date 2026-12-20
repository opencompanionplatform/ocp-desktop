function Stage-OcpStudioNativeTool {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$BuiltPath, [Parameter(Mandatory)][string]$PackagingPath)
    $source = [IO.Path]::GetFullPath($BuiltPath)
    $dest = [IO.Path]::GetFullPath($PackagingPath)
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw Missing native tool: $source }
    if ($source.Equals($dest, [StringComparison]::OrdinalIgnoreCase)) { return }
    $expected = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
    New-Item -ItemType Directory -Path (Split-Path -Parent $dest) -Force | Out-Null
    if (Test-Path -LiteralPath $dest) {
        $item = Get-Item -LiteralPath $dest -Force
        if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw Unexpected staging path: $dest }
        if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash -ceq $expected) { return }
        # Delete the stale staging entry, never overwrite through a hardlink.
        Remove-Item -LiteralPath $dest -Force -ErrorAction Stop
    }
    $sameDrive = [IO.Path]::GetPathRoot($source).Equals([IO.Path]::GetPathRoot($dest), [StringComparison]::OrdinalIgnoreCase)
    if ($sameDrive) {
        New-Item -ItemType HardLink -Path $dest -Target $source -ErrorAction Stop | Out-Null
        Write-Host [RELEASE] Staged Studio tool hardlink: $dest
    } else {
        # NTFS hardlinks cannot cross volumes. Stage a verified independent copy.
        $tmp = $dest + '.' + [Guid]::NewGuid().ToString('N') + '.stage'
        try {
            Copy-Item -LiteralPath $source -Destination $tmp -ErrorAction Stop
            if ((Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash -cne $expected) { throw Cross-volume staging hash mismatch: $dest }
            Move-Item -LiteralPath $tmp -Destination $dest -ErrorAction Stop
        } finally {
            if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force -ErrorAction Stop }
        }
        Write-Host [RELEASE] Staged Studio tool cross-volume copy: $dest
    }
    if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash -cne $expected) { throw Electron staging tool differs from compiled output: $dest }
}
