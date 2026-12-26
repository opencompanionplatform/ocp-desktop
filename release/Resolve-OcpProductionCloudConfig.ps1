function Resolve-OcpProductionCloudConfig {
    param([Parameter(Mandatory=$true)][string]$ConfigPath)
    $config = Get-Content -Raw -LiteralPath $ConfigPath | ConvertFrom-Json
    if ($config.supabaseUrl -cne 'https://cpetxqbqyrtpppbicdbw.supabase.co' -or
        $config.cloudApiUrl -cne 'https://cpetxqbqyrtpppbicdbw.supabase.co/functions/v1/cloud-api' -or
        $config.publishableKey -cnotmatch '^sb_publishable_[A-Za-z0-9_-]+$') {
        throw 'PRODUCTION_CLOUD_CONFIG_REJECTED: expected pinned production public configuration.'
    }
    return $config
}

function Assert-OcpProductionStudioBundle {
    param([Parameter(Mandatory=$true)][string]$DistPath,[Parameter(Mandatory=$true)]$Config)
    $files = @(Get-ChildItem -LiteralPath $DistPath -Recurse -File -Filter '*.js')
    if ($files.Count -eq 0) { throw 'PRODUCTION_STUDIO_BUNDLE_MISSING' }
    $foundApi = $false
    $foundKey = $false
    foreach ($file in $files) {
        $body = [IO.File]::ReadAllText($file.FullName)
        if ($body.Contains('gopybdpdngmsmzncehme.supabase.co') -or $body.Contains('ocp-creator-staging.pages.dev')) {
            throw 'PRODUCTION_STUDIO_STAGING_CONFIG_REJECTED'
        }
        if ($body.Contains([string]$Config.cloudApiUrl)) { $foundApi = $true }
        if ($body.Contains([string]$Config.publishableKey)) { $foundKey = $true }
    }
    if (-not ($foundApi -and $foundKey)) { throw 'PRODUCTION_STUDIO_PUBLIC_CONFIG_MISSING' }
}
