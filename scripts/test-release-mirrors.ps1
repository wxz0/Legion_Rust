# Run in a separate pwsh process. No network access or production credentials required.
$ErrorActionPreference = 'Stop'
$mock = @{
    Objects = @{}; Sleeps = @(); Writes = @(); FailUpload = 0; FailGitee = 0
    Stale = $false; Corrupt = $false; GiteeReads = @()
}
$bytes = [Text.Encoding]::UTF8.GetBytes('signed fixture')
$digest = 'sha256:' + [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
$plugin = 'test-plugin-v2.0.0'
$mirror = "$PSScriptRoot/sync-published-release.ps1"

function New-TestRelease($Version, $Names) {
    $files = foreach ($file in $Names) {
        @{ name = $file; digest = $digest; browser_download_url = "https://fixture.invalid/$Version/$file" }
    }
    [pscustomobject]@{ tag_name = $Version; assets = $files }
}
$fixtures = @{
    catalog = New-TestRelease catalog @('catalog.sig','catalog.json')
    $plugin = New-TestRelease $plugin @('test-plugin-2.0.0.zip','package.json','package.sig','SHA256SUMS.txt')
}
foreach ($v in 'v0.1.5','v0.1.6') {
    $fixtures[$v] = New-TestRelease $v @('Legion-Setup.exe','SHA256SUMS.txt','update.sig','update.json')
}
function Start-Sleep($Seconds) { $mock.Sleeps += $Seconds }
function Invoke-RestMethod($Uri) {
    if ($Uri -like 'https://gitee.com/*') {
        if ($mock.FailGitee -gt 0) { $mock.FailGitee--; throw 'Simulated timeout' }
        if ($Uri.EndsWith('/attach_files')) { return $fixtures[$mock.GiteeReads[-1]].assets }
        $mock.GiteeReads += $Uri.Split('/')[-1]
        return @{ id = 42 }
    }
    if ($Uri.EndsWith('/latest')) { return $fixtures['v0.1.6'] }
    if ($Uri.EndsWith('?per_page=100')) { return @($fixtures.catalog, $fixtures[$plugin]) }
    return $fixtures[$Uri.Split('/')[-1]]
}
function Invoke-WebRequest($Uri, $OutFile) {
    if ($OutFile) {
        if ($mock.Corrupt) { [IO.File]::WriteAllText($OutFile,'bad') }
        else { [IO.File]::WriteAllBytes($OutFile,$bytes) }
        return
    }
    if ($Uri.StartsWith('https://r2.invalid/')) {
        $keyName = $Uri.Substring('https://r2.invalid/'.Length)
        if (!$mock.Objects.ContainsKey($keyName)) { return @{StatusCode=404} }
        if ($mock.Stale -and $keyName.EndsWith('catalog.sig')) {
            $mock.Stale = $false
            return @{StatusCode=404}
        }
    } elseif (!$Uri.StartsWith('https://gitee.com/')) { throw "Unexpected URL $Uri" }
    return @{StatusCode=200; RawContentStream=[IO.MemoryStream]::new($bytes)}
}
function curl { throw 'Unexpected Gitee write' }
function aws {
    if ($mock.FailUpload -gt 0) { $mock.FailUpload--; throw 'Simulated upload failure' }
    $object = $args[3].Replace('s3://mock/','')
    $mock.Writes += $object
    $mock.Objects[$object] = $args[-1]
    $global:LASTEXITCODE = 0
}
function Assert-Mirror($Condition, $Message) { if (!$Condition) { throw $Message } }
function Assert-Rejected([scriptblock]$Operation, $Expected) {
    try { & $Operation } catch {
        if ($_.Exception.Message -like $Expected) { return }
        throw
    }
    throw "Expected error $Expected"
}

$env:GITHUB_REPOSITORY = 'fixture/host'
$env:GITHUB_EVENT_NAME = 'repository_dispatch'
$env:R2_ACCOUNT_ID = $env:R2_ACCESS_KEY_ID = $env:R2_SECRET_ACCESS_KEY = $env:R2_BUCKET = 'mock'
$env:R2_PUBLIC_BASE_URL = 'https://r2.invalid'
$env:GITEE_TOKEN = $env:GH_TOKEN = ''
$env:RUNNER_TEMP = [IO.Directory]::CreateTempSubdirectory('legion-mirror-test-').FullName
try {
    Assert-Rejected { & $mirror -Scope plugins -Destination r2 -Tag v0.1.5 } '*plugin release tag*'
    $mock.FailUpload = 1
    $mock.Stale = $true
    & $mirror -Scope plugins -Destination r2 -Tag $plugin
    Assert-Mirror ($mock.Sleeps -join ',' -eq '5,65') 'Expected upload retry and cache expiry'
    Assert-Mirror ($mock.Writes.Count -eq 6 -and $mock.Writes[4].EndsWith('/catalog.sig')) 'Package must precede catalog'
    Assert-Mirror ($mock.Objects[$mock.Writes[0]] -like '*immutable') 'Package cache'
    Assert-Mirror ($mock.Objects[$mock.Writes[5]] -eq 'public,max-age=60') 'Catalog cache'

    $env:GITHUB_EVENT_NAME = 'schedule'
    & $mirror -Scope plugins -Destination r2 -Tag plugins -CheckCatalog
    Assert-Mirror ($mock.Writes.Count -eq 6) 'Matching catalog should skip uploads'
    $mock.Objects.Clear()
    & $mirror -Scope plugins -Destination r2 -Tag plugins -CheckCatalog
    Assert-Mirror ($mock.Objects.Count -eq 6) 'Missing catalog should trigger backfill'

    $env:GITHUB_EVENT_NAME = 'workflow_dispatch'
    $mock.Objects.Clear()
    & $mirror -Scope app -Destination r2 -Tag v0.1.5
    Assert-Mirror ($mock.Objects.Count -eq 4) 'Old release must not replace latest'
    & $mirror -Scope app -Destination r2 -Tag all
    Assert-Mirror ($mock.Objects['releases/latest/download/update.json'] -eq 'public,max-age=60') 'Latest cache'

    $mock.Objects.Clear()
    $mock.Corrupt = $true
    Assert-Rejected { & $mirror -Scope plugins -Destination r2 -Tag $plugin } '*SHA-256 mismatch*'
    Assert-Mirror ($mock.Objects.Count -eq 0) 'Corrupt download must block package and catalog'
    $mock.Corrupt = $false

    $env:R2_ACCESS_KEY_ID = ''
    $env:GITEE_TOKEN = 'mock'
    $env:GITEE_PLUGIN_REPOSITORY = 'fixture/plugins'
    $mock.FailGitee = 1
    & $mirror -Scope plugins -Destination gitee -Tag $plugin
    Assert-Mirror ($mock.GiteeReads -join ',' -eq "$plugin,catalog") 'Gitee retry and catalog'
    Write-Output 'Release mirror tests passed.'
} finally {
    $scratch = [IO.Path]::GetFullPath($env:RUNNER_TEMP)
    if ([IO.Path]::GetDirectoryName($scratch) -eq [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -and
        [IO.Path]::GetFileName($scratch).StartsWith('legion-mirror-test-')) {
        Remove-Item -LiteralPath $scratch -Recurse -Force
    }
}
