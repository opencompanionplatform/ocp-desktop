[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$UpstreamArchive,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
$upstream = (Resolve-Path -LiteralPath $UpstreamArchive).Path
$out = (Resolve-Path -LiteralPath $OutputDirectory).Path
$expectedIntegrity = 'sha512-OMcPNvqTCFUnNaBlmdgq+lfNqY7gTiSmNRDjY3uAXRyudeKZEZxu3CLtjMQrx4zZxCX2b/mpNqTtwuCJgXhHkw=='
$expectedOutput = '301E3827288476533187A1B08E8D368F1C51EA5A048A2EA2F1700AE5BC213FAE'
$hex = (Get-FileHash -LiteralPath $upstream -Algorithm SHA512).Hash
$bytes = for ($i = 0; $i -lt $hex.Length; $i += 2) {
    [Convert]::ToByte($hex.Substring($i, 2), 16)
}
if (('sha512-' + [Convert]::ToBase64String([byte[]]$bytes)) -cne $expectedIntegrity) {
    throw 'Unexpected upstream node-gyp archive integrity.'
}
$destination = Join-Path $out 'node-gyp-12.4.0-ocp.1.tgz'
if (Test-Path -LiteralPath $destination) { throw 'Refusing to overwrite existing vendor package.' }
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('ocp-node-gyp-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    tar.exe -xf $upstream -C $scratch
    if ($LASTEXITCODE -ne 0) { throw 'Upstream extraction failed.' }
    $pkg = Join-Path $scratch 'package'
    $f = Join-Path $pkg 'lib\install.js'
    $v = [IO.File]::ReadAllText($f)
    $old = '              tar.extract({' + [char]10 + '                strip: 1,' + [char]10 + '                cwd: tarExtractDir,' + [char]10 + '                filter: isValid,' + [char]10 + '                onwarn' + [char]10 + '              })'
    $new = '              async source => tar.extract({' + [char]10 + '                input: source,' + [char]10 + '                strip: 1,' + [char]10 + '                cwd: tarExtractDir,' + [char]10 + '                filter: isValid,' + [char]10 + '                onwarn' + [char]10 + '              })'
    if ($v.IndexOf($old) -lt 0 -or $v.IndexOf($old) -ne $v.LastIndexOf($old)) {
        throw 'Expected upstream extraction call must match exactly once.'
    }
    [IO.File]::WriteAllText($f, $v.Replace($old, $new), [Text.UTF8Encoding]::new($false))
    $m = Join-Path $pkg 'package.json'
    $j = Get-Content -LiteralPath $m -Raw | ConvertFrom-Json
    if ($j.name -cne 'node-gyp' -or $j.version -cne '12.4.0' -or $j.dependencies.tar -cne '^7.5.4') {
        throw 'Unexpected upstream manifest.'
    }
    $j.version = '12.4.0-ocp.1'
    $j.dependencies.tar = '8.1.3'
    [IO.File]::WriteAllText($m, ($j | ConvertTo-Json -Depth 30) + [char]10, [Text.UTF8Encoding]::new($false))
    node --check $f
    if ($LASTEXITCODE -ne 0) { throw 'Patched source syntax check failed.' }
    npm pack $pkg --ignore-scripts --json --pack-destination $scratch
    if ($LASTEXITCODE -ne 0) { throw 'Repack failed.' }
    $result = Join-Path $scratch 'node-gyp-12.4.0-ocp.1.tgz'
    if ((Get-FileHash -LiteralPath $result).Hash -cne $expectedOutput) {
        throw 'Repacked bytes differ from the reviewed artifact. Do not use without review.'
    }
    Copy-Item -LiteralPath $result -Destination $destination
    Write-Host "Verified vendor package: $destination"
} finally {
    [IO.Directory]::Delete($scratch, $true)
}
