[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$GodotExe,
    [Parameter(Mandatory=$true)][string]$EvidenceDirectory,
    [ValidateRange(10,180)][int]$TimeoutSeconds=90
)
Set-StrictMode -Version Latest
$ErrorActionPreference='Stop'
$target=[IO.Path]::GetFullPath($GodotExe)
if(-not(Test-Path -LiteralPath $target -PathType Leaf)){throw 'GODOT_EDITOR_EXECUTABLE_MISSING'}
if($target.EndsWith('_console.exe',[StringComparison]::OrdinalIgnoreCase)){
    $engine=$target.Substring(0,$target.Length-'_console.exe'.Length)+'.exe'
    if(Test-Path -LiteralPath $engine -PathType Leaf){$target=$engine}
}
$evidence=[IO.Path]::GetFullPath($EvidenceDirectory)
New-Item -ItemType Directory -Path $evidence -Force|Out-Null
$probe=Join-Path $evidence '.godot-editor-probe'
$roaming=Join-Path $probe 'Roaming'
$local=Join-Path $probe 'Local'
New-Item -ItemType Directory -Path $probe,$roaming,$local -Force|Out-Null
[IO.File]::WriteAllText((Join-Path $probe 'project.godot'),"[application]`nconfig/name=`"OCP Godot Editor Readiness`"`n",[Text.UTF8Encoding]::new($false))
$log=Join-Path $evidence 'godot-editor-readiness.log'
$report=Join-Path $evidence 'godot-editor-readiness.json'
$info=[Diagnostics.ProcessStartInfo]::new($target)
$info.WorkingDirectory=$probe
$info.UseShellExecute=$false
$info.CreateNoWindow=$true
# Windows ARM64 Godot 4.7.1 exhibits a startup hang when stdout/stderr
# are redirected as .NET pipes. Let Godot write its own diagnostic log.
$info.RedirectStandardOutput=$false
$info.RedirectStandardError=$false
$args=@('--headless','--path',$probe,'--editor','--quit','--log-file',$log)
$info.Arguments=(($args|ForEach-Object{'"'+([string]$_).Replace('"','\"')+'"'}) -join ' ')
$info.EnvironmentVariables['APPDATA']=$roaming
$info.EnvironmentVariables['LOCALAPPDATA']=$local
$result=[ordered]@{schema='ocp.godot-editor-readiness/1';timestampUtc=[DateTime]::UtcNow.ToString('o');executable=$target;timeoutSeconds=$TimeoutSeconds;pid=$null;exited=$false;exitCode=$null;elapsedMs=0;logPath=$log;pass=$false;error=''}
$p=$null
try{
    # A reused evidence directory must not satisfy this attempt with an old log.
    if (Test-Path -LiteralPath $log -PathType Leaf) {
        Remove-Item -LiteralPath $log -Force
    }
    $p = & (Join-Path $PSScriptRoot 'Start-OcpGodotArm64Editor.ps1') -StartInfo $info
    if($null -eq $p){throw 'GODOT_START_FAILED'}
    $result.pid=$p.Id
    $watch=[Diagnostics.Stopwatch]::StartNew()
    $result.exited=$p.WaitForExit($TimeoutSeconds*1000)
    $result.elapsedMs=$watch.ElapsedMilliseconds
    if($result.exited){$result.exitCode=$p.ExitCode}
    else{
        try{$p.Kill()}catch{$result.error='kill failed: '+$_.Exception.Message}
    }
    $result.pass=($result.exited -and $result.exitCode -eq 0 -and (Test-Path -LiteralPath $log -PathType Leaf))
}catch{$result.error=$_.Exception.Message}
finally{
    if($null -ne $p){$p.Dispose()}
    [IO.File]::WriteAllText($report,($result|ConvertTo-Json -Depth 5),[Text.UTF8Encoding]::new($false))
}
if(-not $result.pass){
    throw "GODOT_EDITOR_STARTUP_BLOCKED: exited=$($result.exited) code=$($result.exitCode) elapsed_ms=$($result.elapsedMs); evidence=$report. Do not begin official ARM64 build."
}
Write-Host "GODOT_EDITOR_READINESS=PASS elapsed_ms=$($result.elapsedMs)"
