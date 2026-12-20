# Central Windows movement transport policy. ARM64 keeps its accepted file
# path; x64 always defaults to UDP. Explicit file is diagnostic-only on x64.
function Resolve-OcpWindowsMovementTransport {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory=$true)][ValidateSet('arm64','x86_64')][string]$Arch,
        [AllowEmptyString()][string]$Requested='',
        [switch]$AllowLocalFile
    )
    $chosen=if([string]::IsNullOrWhiteSpace($Requested)){
        if($Arch -eq 'x86_64'){'udp'}else{'file'}
    }else{$Requested}
    if($chosen -cnotin @('file','udp')){throw 'Unsupported Windows movement transport.'}
    if($Arch -eq 'x86_64' -and $chosen -cne 'udp' -and -not $AllowLocalFile){
        throw 'X64_MOVEMENT_REGRESSION_BLOCKED: x64 release/candidate requires UDP; file is diagnostic-only.'
    }
    return $chosen
}
