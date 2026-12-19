[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$GiteeRepository,
    [Parameter(Mandatory)][string]$Token,
    [string]$Directory = 'target/dist',
    [string]$Title = '',
    [string]$Body = '',
    [string]$TargetCommitish = 'main',
    [string[]]$Assets = @('Legion-Setup.exe', 'SHA256SUMS.txt', 'update.sig', 'update.json')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $directoryPath = (Resolve-Path -LiteralPath $Directory).Path
    if (!$Assets.Count) { throw 'At least one asset is required.' }
    foreach ($name in $Assets) {
        if ($name -cnotmatch '^[A-Za-z0-9][A-Za-z0-9._+-]*$' -or
            !(Test-Path -LiteralPath (Join-Path $directoryPath $name) -PathType Leaf)) {
            throw "Invalid or missing asset: $name."
        }
    }

    $headers = @{
        Accept = 'application/json'
        Authorization = "Bearer $Token"
    }
    $api = "https://gitee.com/api/v5/repos/$GiteeRepository"
    $encodedTag = [Uri]::EscapeDataString($Tag)
    $limits = @{ ConnectionTimeoutSeconds = 20; OperationTimeoutSeconds = 45 }
    $read = $limits + @{ MaximumRetryCount = 2; RetryIntervalSec = 3 }
    $transferTimeoutSeconds = 3600
    $downloadOptions = $read.Clone()
    $downloadOptions.OperationTimeoutSeconds = $transferTimeoutSeconds

    Write-Output "Looking up Gitee release $GiteeRepository/$Tag."
    try {
        $release = Invoke-RestMethod -Uri "$api/releases/tags/$encodedTag" -Headers $headers @read
    } catch {
        if ([int]$_.Exception.Response.StatusCode -ne 404) { throw }
        $release = $null
    }
    # Gitee also returns HTTP 200 with a JSON null for an existing tag without a release.
    if ($null -eq $release) {
        Write-Output "Creating Gitee release $Tag."
        $payload = @{
            access_token = $Token
            tag_name = $Tag
            name = if ($Title) { $Title } else { $Tag }
            body = if ($Body) { $Body } else { "Legion Rust $Tag" }
            target_commitish = $TargetCommitish
            prerelease = $false
        } | ConvertTo-Json -Compress
        $release = Invoke-RestMethod -Method Post -Uri "$api/releases" -Headers $headers @limits `
            -ContentType 'application/json; charset=utf-8' -Body $payload
    }

    if (!$release.id) {
        throw "Gitee did not return a release id for $Tag."
    }
    Write-Output "Using Gitee release id $($release.id) for $Tag."

    $files = "$api/releases/$($release.id)/attach_files"
    $attachments = Invoke-RestMethod -Uri $files -Headers $headers @read
    foreach ($name in $Assets) {
        $path = Join-Path $directoryPath $name
        $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        $url = "https://gitee.com/$GiteeRepository/releases/download/$encodedTag/$name"
        $existing = $attachments | Where-Object name -CEQ $name
        if ($existing) {
            $download = Invoke-WebRequest -Uri $url @downloadOptions
            if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($download.RawContentStream)) -eq $hash) {
                Write-Output "Already synchronized $name."
                continue
            }
            if ($Tag -cne 'catalog' -or !$existing.id) { throw "Refusing to replace $Tag/$name." }
            Invoke-RestMethod -Method Delete -Uri "$files/$($existing.id)" -Headers $headers @limits | Out-Null
        }
        Write-Output "Uploading $name (timeout $transferTimeoutSeconds seconds)."
        # Slow cross-region uploads can pause for minutes. Bound the entire request without a low-speed cutoff.
        $sink = if ($IsWindows) { 'NUL' } else { '/dev/null' }
        $report = "form-string = `"access_token=$Token`"" | & curl --config - `
            --http1.1 --header 'Expect:' --silent --show-error --connect-timeout 20 --max-time $transferTimeoutSeconds `
            --output $sink --form "file=@$path" `
            --write-out "%{http_code} %{size_upload} bytes sent in %{time_total}s" $files
        Write-Output "Gitee HTTP $report"
        if ($LASTEXITCODE -ne 0 -or $report -notmatch '^2[0-9][0-9] ') {
            throw "Upload of $name failed (curl $LASTEXITCODE, HTTP $report)."
        }
        Write-Output "Verifying $name."
        $download = Invoke-WebRequest -Uri $url @downloadOptions
        if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($download.RawContentStream)) -ne $hash) {
            throw "Gitee SHA-256 mismatch for $Tag/$name."
        }
    }
    Write-Output "Synchronized $Tag to Gitee repository $GiteeRepository."
} finally {
    Pop-Location
}
