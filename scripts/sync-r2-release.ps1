[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$Bucket,
    [Parameter(Mandatory)][string]$AccountId,
    [Parameter(Mandatory)][string]$AccessKeyId,
    [Parameter(Mandatory)][string]$SecretAccessKey,
    [string]$Directory = 'target/dist',
    [string]$PublicBaseUrl = 'https://lrdownload.ccxzwnn.cv',
    [string]$Prefix = '',
    [switch]$PublishLatest,
    [string[]]$Assets = @('Legion-Setup.exe', 'SHA256SUMS.txt', 'update.sig', 'update.json')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    if ($PublicBaseUrl -notmatch '^https://[A-Za-z0-9.-]+$') {
        throw 'PublicBaseUrl must be an HTTPS origin without a path.'
    }
    if ($Prefix -and $Prefix -notmatch '^[A-Za-z0-9._-]+/$') {
        throw 'Prefix must be empty or a single safe path segment ending in /.'
    }
    if (!$Assets.Count) { throw 'At least one asset is required.' }
    $directoryPath = (Resolve-Path -LiteralPath $Directory).Path
    foreach ($name in $Assets) {
        if ($name -cnotmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*$' -or
            !(Test-Path -LiteralPath (Join-Path $directoryPath $name) -PathType Leaf)) {
            throw "Invalid or missing asset: $name."
        }
    }

    if (!(Get-Command aws -ErrorAction SilentlyContinue)) {
        throw 'AWS CLI is required to upload Cloudflare R2 objects.'
    }
    $env:AWS_ACCESS_KEY_ID = $AccessKeyId
    $env:AWS_SECRET_ACCESS_KEY = $SecretAccessKey
    $env:AWS_DEFAULT_REGION = 'auto'
    $endpoint = "https://$AccountId.r2.cloudflarestorage.com"
    $tagPrefix = "$Prefix" + "releases/download/$Tag/"
    $latestPrefix = "$Prefix" + 'releases/latest/download/'
    $publicOrigin = $PublicBaseUrl.TrimEnd('/')

    function Get-ContentType([string]$Name) {
        switch ([IO.Path]::GetExtension($Name).ToLowerInvariant()) {
            '.json' { 'application/json; charset=utf-8'; break }
            '.sig' { 'application/octet-stream'; break }
            '.exe' { 'application/vnd.microsoft.portable-executable'; break }
            '.zip' { 'application/zip'; break }
            '.txt' { 'text/plain; charset=utf-8'; break }
            default { 'application/octet-stream' }
        }
    }

    function Publish-Object([string]$Name, [string]$ObjectKey) {
        $path = Join-Path $directoryPath $Name
        $uri = "s3://$Bucket/$ObjectKey"
        $contentType = Get-ContentType $Name
        $cacheControl = if ($ObjectKey -match '(^|/)latest/') {
            'public,max-age=60'
        } else {
            'public,max-age=31536000,immutable'
        }
        Write-Output "Uploading $ObjectKey."
        & aws s3 cp $path $uri --endpoint-url $endpoint --no-progress --content-type $contentType --cache-control $cacheControl
        if ($LASTEXITCODE -ne 0) { throw "R2 upload failed for $ObjectKey." }

        $publicUrl = "$publicOrigin/$ObjectKey"
        $download = Invoke-WebRequest -Uri $publicUrl -UseBasicParsing -TimeoutSec 60
        $expected = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash
        $actual = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($download.RawContentStream))
        if ($actual -cne $expected) { throw "R2 SHA-256 mismatch for $ObjectKey." }
    }

    foreach ($name in $Assets) {
        Publish-Object $name "$tagPrefix$name"
    }
    if ($PublishLatest) {
        foreach ($name in $Assets) {
            Publish-Object $name "$latestPrefix$name"
        }
    }
    Write-Output "Synchronized $Tag to Cloudflare R2 bucket $Bucket."
} finally {
    Remove-Item Env:AWS_ACCESS_KEY_ID, Env:AWS_SECRET_ACCESS_KEY, Env:AWS_DEFAULT_REGION -ErrorAction SilentlyContinue
    Pop-Location
}
