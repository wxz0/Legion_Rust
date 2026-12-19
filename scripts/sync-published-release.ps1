[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('app','plugins')][string]$Scope,
    [Parameter(Mandatory)][ValidateSet('gitee','r2')][string]$Destination,
    [Parameter(Mandatory)][string]$Tag,
    [switch]$CheckCatalog
)

$ErrorActionPreference = 'Stop'
$pluginTag = '^([a-z0-9]+(?:-[a-z0-9]+)*)-v([0-9]+\.[0-9]+\.[0-9]+)\z'
$appTag = '^v[0-9]+\.[0-9]+\.[0-9]+\z'
$catalogFiles = @('catalog.sig','catalog.json')
$repo = if ($Scope -eq 'app') { $env:GITHUB_REPOSITORY } else { 'wxz0/legion-rust-plugins' }
$api = "https://api.github.com/repos/$repo/releases"
$headers = @{}
if ($env:GH_TOKEN) { $headers.Authorization = "Bearer $env:GH_TOKEN" }
if ($env:GITHUB_EVENT_NAME -eq 'repository_dispatch' -and $Tag -cnotmatch $pluginTag) {
    throw 'Expected a plugin release tag in the dispatch payload.'
}
if ($Destination -eq 'gitee') {
    if (!$env:GITEE_TOKEN) { throw 'Configure GITEE_TOKEN.' }
    $target = if ($Scope -eq 'app') { $env:GITEE_REPOSITORY } else { $env:GITEE_PLUGIN_REPOSITORY }
} else {
    if (!$env:R2_ACCOUNT_ID -or !$env:R2_ACCESS_KEY_ID -or !$env:R2_SECRET_ACCESS_KEY) {
        throw 'Configure R2_ACCOUNT_ID, R2_ACCESS_KEY_ID and R2_SECRET_ACCESS_KEY.'
    }
    if ($env:R2_PUBLIC_BASE_URL -notmatch '^https://[A-Za-z0-9.-]+$') { throw 'Invalid R2 public origin.' }
}

function Invoke-WithRetry([scriptblock]$Operation) {
    foreach ($attempt in 1..3) {
        try {
            & $Operation
            return
        } catch {
            if ($attempt -eq 3) { throw }
            Write-Warning "Attempt $attempt failed. Retrying in $(5 * $attempt) seconds."
            Start-Sleep -Seconds (5 * $attempt)
        }
    }
}

function Test-CurrentCatalog($Release) {
    foreach ($name in $catalogFiles) {
        $uri = "$env:R2_PUBLIC_BASE_URL/plugins/releases/download/catalog/$name"
        $response = Invoke-WebRequest -Uri $uri -TimeoutSec 60 -SkipHttpErrorCheck
        if ($response.StatusCode -eq 404) { return $false }
        if ($response.StatusCode -ne 200) { throw "R2 returned $($response.StatusCode) for $name." }
        $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($response.RawContentStream))
        $asset = $Release.assets | Where-Object name -CEQ $name
        if ($asset.digest -ne "sha256:$hash") { return $false }
    }
    return $true
}

function Sync-Release($Release, [string[]]$Files, [switch]$Latest) {
    $version = $Release.tag_name
    if ($Release.draft -or $Release.prerelease) { throw "Expected a published stable release for $version." }
    $directory = Join-Path $env:RUNNER_TEMP "legion-mirror/$version"
    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    Write-Host "Mirroring $repo $version to $Destination."
    foreach ($name in $Files) {
        $asset = $Release.assets | Where-Object name -CEQ $name
        if ($asset.digest -notmatch '^sha256:[0-9a-f]{64}$') { throw "Missing GitHub SHA-256 for $version/$name." }
        $path = Join-Path $directory $name
        Invoke-WithRetry {
            # Public download redirects never receive the API token.
            Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $path -ConnectionTimeoutSeconds 20 -OperationTimeoutSeconds 3600
            if ("sha256:$((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash)" -ne $asset.digest) {
                throw "GitHub SHA-256 mismatch for $version/$name."
            }
        }
    }
    $params = @{ Tag = $version; Assets = $Files; Directory = $directory }
    if ($Destination -eq 'gitee') {
        Invoke-WithRetry {
            & "$PSScriptRoot/sync-gitee-release.ps1" @params -GiteeRepository $target -Token $env:GITEE_TOKEN
        }
    } else {
        $params.Prefix = if ($Scope -eq 'plugins') { 'plugins/' } else { '' }
        $params.PublishLatest = $Latest
        $params.AccountId = $env:R2_ACCOUNT_ID
        $params.AccessKeyId = $env:R2_ACCESS_KEY_ID
        $params.SecretAccessKey = $env:R2_SECRET_ACCESS_KEY
        Invoke-WithRetry {
            & "$PSScriptRoot/sync-r2-release.ps1" @params -Bucket $env:R2_BUCKET -PublicBaseUrl $env:R2_PUBLIC_BASE_URL
        }
    }
}

if ($Scope -eq 'app') {
    if ($Tag -cne 'all' -and $Tag -cnotmatch $appTag) { throw 'Invalid app tag.' }
    $latest = Invoke-WithRetry { Invoke-RestMethod "$api/latest" -Headers $headers -TimeoutSec 45 }
    $release = if ($Tag -ceq 'all' -or $Tag -ceq $latest.tag_name) {
        $latest
    } else {
        Invoke-WithRetry { Invoke-RestMethod "$api/tags/$Tag" -Headers $headers -TimeoutSec 45 }
    }
    if ($release.tag_name -cnotmatch $appTag) { throw 'Invalid app release.' }
    Sync-Release $release @('Legion-Setup.exe','SHA256SUMS.txt','update.sig','update.json') -Latest:($release.tag_name -ceq $latest.tag_name)
    return
}

if ($Tag -cnotin 'all','plugins','catalog' -and $Tag -cnotmatch $pluginTag) { throw 'Invalid plugin tag.' }
$catalog = Invoke-WithRetry { Invoke-RestMethod "$api/tags/catalog" -Headers $headers -TimeoutSec 45 }
if ($catalog.tag_name -cne 'catalog') { throw 'Invalid plugin catalog release.' }
if ($CheckCatalog -and (Invoke-WithRetry { Test-CurrentCatalog $catalog })) {
    Write-Host 'R2 catalog and signature match GitHub.'
    return
}
if ($Tag -cin 'plugins','all') {
    $packages = Invoke-WithRetry {
        $pages = Invoke-RestMethod "${api}?per_page=100" -FollowRelLink -Headers $headers -TimeoutSec 45
        $pages | ForEach-Object { $_ } | Where-Object { !$_.draft -and !$_.prerelease -and $_.tag_name -cne 'catalog' }
    }
} elseif ($Tag -cne 'catalog') {
    $packages = Invoke-WithRetry { Invoke-RestMethod "$api/tags/$Tag" -Headers $headers -TimeoutSec 45 }
} else {
    $packages = @()
}
foreach ($package in $packages) {
    if ($package.tag_name -cnotmatch $pluginTag) { throw 'Invalid plugin release.' }
    Sync-Release $package @("$($Matches[1])-$($Matches[2]).zip",'package.json','package.sig','SHA256SUMS.txt')
}
# Advertise the new catalog only after every requested package has been verified.
Sync-Release $catalog $catalogFiles
