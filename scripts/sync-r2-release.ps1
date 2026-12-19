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
        $cacheControl = if ($Tag -ceq 'catalog' -or $ObjectKey.StartsWith($latestPrefix)) {
            'public,max-age=60'
        } else {
            'public,max-age=31536000,immutable'
        }
        Write-Output "Uploading $ObjectKey."
        & aws s3 cp $path $uri --endpoint-url $endpoint --no-progress --content-type $contentType --cache-control $cacheControl
        if ($LASTEXITCODE -ne 0) { throw "R2 upload failed for $ObjectKey." }
    }

    function Publish-Set([string]$KeyPrefix) {
        # Upload both halves of a rolling manifest before waiting for cached reads.
        foreach ($name in $Assets) { Publish-Object $name "$KeyPrefix$name" }
        foreach ($name in $Assets) {
            $key = "$KeyPrefix$name"
            $expected = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $directoryPath $name)).Hash
            foreach ($attempt in 1..2) {
                $download = Invoke-WebRequest -Uri "$publicOrigin/$key" -TimeoutSec 60 -SkipHttpErrorCheck
                if ($download.StatusCode -eq 200) {
                    $actual = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($download.RawContentStream))
                    if ($actual -ceq $expected) { break }
                } elseif ($download.StatusCode -ne 404) {
                    throw "R2 returned HTTP $($download.StatusCode) for $key."
                }
                if ($attempt -eq 2 -or ($Tag -cne 'catalog' -and $KeyPrefix -cne $latestPrefix)) {
                    throw "R2 verification failed for $key (HTTP $($download.StatusCode))."
                }
                Write-Output "Waiting for the previous cached version of $key to expire."
                Start-Sleep -Seconds 65
            }
        }
    }
    Publish-Set $tagPrefix
    if ($PublishLatest) { Publish-Set $latestPrefix }
    Write-Output "Synchronized $Tag to Cloudflare R2 bucket $Bucket."
} finally {
    Remove-Item Env:AWS_ACCESS_KEY_ID, Env:AWS_SECRET_ACCESS_KEY, Env:AWS_DEFAULT_REGION -ErrorAction SilentlyContinue
    Pop-Location
}
