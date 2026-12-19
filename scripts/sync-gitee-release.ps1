[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$GiteeRepository,
    [Parameter(Mandatory)][string]$Token,
    [string]$Directory = 'target/dist',
    [string]$Title = '',
    [string]$Body = '',
    [string]$TargetCommitish = 'main',
    [string[]]$Assets = @('Legion-Setup.exe', 'update.json', 'update.sig', 'SHA256SUMS.txt')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $directoryPath = (Resolve-Path -LiteralPath $Directory).Path
    $names = @($Assets | Where-Object { Test-Path -LiteralPath (Join-Path $directoryPath $_) -PathType Leaf })
    if ($names.Count -eq 0) {
        throw "No release assets were found in $directoryPath."
    }

    $headers = @{
        Accept = 'application/json'
        Authorization = "token $Token"
    }
    $api = "https://gitee.com/api/v5/repos/$GiteeRepository"
    $query = "access_token=$([Uri]::EscapeDataString($Token))"
    $encodedTag = [Uri]::EscapeDataString($Tag)

    try {
        $release = Invoke-RestMethod -Method Get -Uri "$api/releases/tags/$encodedTag`?$query" -Headers $headers
    } catch {
        if ($_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 404) {
            $payload = @{
                access_token = $Token
                tag_name = $Tag
                name = if ($Title) { $Title } else { $Tag }
                body = $Body
                target_commitish = $TargetCommitish
                prerelease = $false
            } | ConvertTo-Json -Compress
            $release = Invoke-RestMethod -Method Post -Uri "$api/releases?$query" -Headers $headers `
                -ContentType 'application/json; charset=utf-8' -Body $payload
        } else {
            throw
        }
    }

    if (!$release.id) {
        throw "Gitee did not return a release id for $Tag."
    }
    Write-Output "Using Gitee release id $($release.id) for $Tag."

    $attachments = @()
    try {
        $attachments = @(Invoke-RestMethod -Method Get -Uri "$api/releases/$($release.id)/attach_files?$query" -Headers $headers)
    } catch {
        Write-Warning "Could not list existing Gitee attachments. Continuing with upload: $($_.Exception.Message)"
    }
    foreach ($name in $names) {
        foreach ($attachment in @($attachments | Where-Object name -eq $name)) {
            Invoke-RestMethod -Method Delete -Uri "$api/releases/$($release.id)/attach_files/$($attachment.id)?$query" -Headers $headers | Out-Null
        }
        $path = Join-Path $directoryPath $name
        Invoke-RestMethod -Method Post -Uri "$api/releases/$($release.id)/attach_files?$query" -Headers $headers `
            -Form @{ access_token = $Token; file = Get-Item -LiteralPath $path } | Out-Null
    }

    try {
        $final = @(Invoke-RestMethod -Method Get -Uri "$api/releases/$($release.id)/attach_files?$query" -Headers $headers)
        foreach ($name in $names) {
            if (!($final | Where-Object name -eq $name)) {
                throw "Gitee release $Tag is missing attachment $name."
            }
        }
    } catch {
        Write-Warning "Could not verify Gitee attachments after upload: $($_.Exception.Message)"
    }
    Write-Output "Synchronized $Tag to Gitee repository $GiteeRepository."
} finally {
    Pop-Location
}
