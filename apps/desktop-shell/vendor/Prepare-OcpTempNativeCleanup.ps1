[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$UpstreamArchive,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference = 'Stop'
$upstream = (Resolve-Path -LiteralPath $UpstreamArchive).Path
$out = (Resolve-Path -LiteralPath $OutputDirectory).Path
$expectedIntegrity = 'sha512-yYrrsWnrXMcdsnu/7YMYAofM1ktpL5By7vZhf15CrXijWWrEYZks5AXBudalfSWJLlnen/QUJUB5aoB0kqZUGA=='
$expectedOutput = '596E0AE4480159B4D12E70D0A8C1B59B20A56154EDD0EA5419DEA94A90A2EF0A'
$hex = (Get-FileHash -LiteralPath $upstream -Algorithm SHA512).Hash
$bytes = for ($i = 0; $i -lt $hex.Length; $i += 2) { [Convert]::ToByte($hex.Substring($i, 2), 16) }
if (('sha512-' + [Convert]::ToBase64String([byte[]]$bytes)) -cne $expectedIntegrity) { throw 'Unexpected upstream temp archive integrity.' }
$dest = Join-Path $out 'temp-0.9.4-ocp.1.tgz'
if (Test-Path -LiteralPath $dest) { throw 'Refusing to overwrite existing archive.' }
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('ocp-temp-patch-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    tar.exe -xf $upstream -C $scratch
    if ($LASTEXITCODE -ne 0) { throw 'Extraction failed.' }
    $p = Join-Path $scratch 'package\lib\temp.js'
    $v = [IO.File]::ReadAllText($p)
    $old = 'let rimraf     = require(''rimraf'');'
    $new = '// OCP: native, literal-path cleanup for the supported Node 22+ build toolchain.' + [char]10 + 'const rimraf = (target, options, callback) => fs.rm(target, { recursive: true, force: true, maxRetries: options.maxBusyTries }, callback);'
    $old2 = 'const rimrafSync = rimraf.sync;'
    $new2 = 'const rimrafSync = (target, options) => fs.rmSync(target, { recursive: true, force: true, maxRetries: options.maxBusyTries });'
    foreach ($needle in @($old, $old2)) {
        if ($v.IndexOf($needle) -lt 0 -or $v.IndexOf($needle) -ne $v.LastIndexOf($needle)) { throw 'Patch context mismatch.' }
    }
    [IO.File]::WriteAllText($p, $v.Replace($old,$new).Replace($old2,$new2), [Text.UTF8Encoding]::new($false))
    $m = Join-Path $scratch 'package\package.json'
    $manifest = Get-Content -LiteralPath $m -Raw | ConvertFrom-Json
    if ($manifest.name -cne 'temp' -or $manifest.version -cne '0.9.4' -or $manifest.dependencies.rimraf -cne '~2.6.2') { throw 'Unexpected manifest.' }
    $manifest.version = '0.9.4-ocp.1'
    $manifest.dependencies.PSObject.Properties.Remove('rimraf')
    $manifest.engines.node = '>=22'
    [IO.File]::WriteAllText($m, ($manifest | ConvertTo-Json -Depth 20) + [char]10, [Text.UTF8Encoding]::new($false))
    node --check $p
    if ($LASTEXITCODE -ne 0) { throw 'Syntax check failed.' }
    npm pack (Join-Path $scratch 'package') --ignore-scripts --json --pack-destination $scratch
    if ($LASTEXITCODE -ne 0) { throw 'Pack failed.' }
    $result = Join-Path $scratch 'temp-0.9.4-ocp.1.tgz'
    if ((Get-FileHash -LiteralPath $result).Hash -cne $expectedOutput) { throw 'Repacked bytes differ from reviewed archive.' }
    Copy-Item -LiteralPath $result -Destination $dest
    Write-Host "Verified vendor package: $dest"
} finally { [IO.Directory]::Delete($scratch, $true) }
