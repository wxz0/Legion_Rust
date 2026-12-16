[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][string]$CLI,
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9_-]+/[A-Za-z0-9_.-]+$')][string]$Repository,
    [string]$Output = 'dist',
    [string]$OpenSSL = 'openssl'
)

. "$PSScriptRoot/registry.ps1"
if (!(Test-Path -LiteralPath "$PSScriptRoot/../LICENSE" -PathType Leaf)) {
    throw 'Add the owner-approved plugin repository LICENSE before signing a release.'
}
$packageDirectory = Join-Path $Output 'package'
$catalogDirectory = Join-Path $Output 'catalog'
$existing = Join-Path $Output 'existing'
$info = & "$PSScriptRoot/pack-plugin.ps1" -Directory $Directory -CLI $CLI -Output $packageDirectory -OpenSSL $OpenSSL -Sign
if ($Tag -cne "$($info.id)-v$($info.version)") { throw 'Git tag does not match the plugin manifest.' }
& "$PSScriptRoot/verify-artifacts.ps1" -Directory $packageDirectory -OpenSSL $OpenSSL
$assets = @("$($info.id)-$($info.version).zip", 'package.json', 'package.sig')
[IO.File]::WriteAllLines((Join-Path (Resolve-Path -LiteralPath $packageDirectory).Path 'SHA256SUMS.txt'),
    [string[]]@($assets | ForEach-Object { "$(Get-Sha256 (Join-Path $packageDirectory $_))  $_" }))
$assets += 'SHA256SUMS.txt'

function Download-Verified($Release, $Files, $Local, $Verification) {
    New-Item -ItemType Directory -Path $Verification -Force | Out-Null
    gh release download $Release --repo $Repository --dir $Verification
    foreach ($file in $Files) {
        if ((Get-Sha256 (Join-Path $Local $file)) -ne (Get-Sha256 (Join-Path $Verification $file))) {
            throw "GitHub attachment differs from the signed artifact: $file"
        }
    }
}

$releases = @(gh api --paginate "repos/$Repository/releases" --jq '.[] | {tag_name, draft}' | ForEach-Object { ConvertFrom-Json -InputObject $_ })
$previousCatalog = $releases | Where-Object tag_name -CEQ 'catalog' | Select-Object -First 1
$catalogArguments = @{}
if ($previousCatalog -and !$previousCatalog.draft) {
    New-Item -ItemType Directory -Path $existing -Force | Out-Null
    gh release download catalog --repo $Repository --dir $existing
    $catalogArguments.Existing = $existing
}
& "$PSScriptRoot/build-catalog.ps1" -PackageDirectory $packageDirectory -PluginDirectory $Directory -Output $catalogDirectory -Repository $Repository -OpenSSL $OpenSSL @catalogArguments

$previous = $releases | Where-Object tag_name -CEQ $Tag | Select-Object -First 1
$packageAssets = $assets | ForEach-Object { Join-Path $packageDirectory $_ }
if (!$previous) { gh release create $Tag --repo $Repository --verify-tag --draft --notes "Release of $($info.id)." }
if (!$previous -or $previous.draft) { gh release upload $Tag @packageAssets --repo $Repository --clobber }
Download-Verified $Tag $assets $packageDirectory (Join-Path $Output 'package-upload')
if (!$previous -or $previous.draft) { gh release edit $Tag --repo $Repository --draft=false --latest=false }

$catalogAssets = 'catalog.json','catalog.sig'
$catalogFiles = $catalogAssets | ForEach-Object { Join-Path $catalogDirectory $_ }
if (!$previousCatalog) { gh release create catalog --repo $Repository --target $env:GITHUB_SHA --draft --title 'Plugin catalog' --notes 'Signed Legion Rust plugin catalog.' }
gh release upload catalog @catalogFiles --repo $Repository --clobber
Download-Verified 'catalog' $catalogAssets $catalogDirectory (Join-Path $Output 'catalog-upload')
if (!$previousCatalog -or $previousCatalog.draft) { gh release edit catalog --repo $Repository --draft=false --latest=false }
