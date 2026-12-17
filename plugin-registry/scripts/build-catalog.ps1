[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PackageDirectory,
    [Parameter(Mandatory)][string]$PluginDirectory,
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9_-]+/[A-Za-z0-9_.-]+$')][string]$Repository,
    [string]$Existing,
    [string]$OpenSSL = 'openssl',
    [switch]$Unsigned
)

. "$PSScriptRoot/registry.ps1"
$package = Get-Content -LiteralPath (Join-Path $PackageDirectory 'package.json') -Raw | ConvertFrom-Json -AsHashtable
$descriptor = Get-Content -LiteralPath (Join-Path $PluginDirectory 'tests/registry.json') -Raw | ConvertFrom-Json -AsHashtable
$version = [version]$package.version
$id = $package.id
$tag = "$id-v$($package.version)"
$archive = "$id-$($package.version).zip"
$asset = Join-Path $PackageDirectory $archive
$repo = "https://github.com/$Repository"
$catalog = [ordered]@{
    schema_version=1; registry='LegionRustOfficialPlugins'; generated_at=''
    key_id='plugin-key-1'; plugins=@()
}
if ($Existing) {
    $oldManifest = Join-Path $Existing 'catalog.json'
    Test-PluginSignature $oldManifest (Join-Path $Existing 'catalog.sig') $OpenSSL
    $catalog = Get-Content -LiteralPath $oldManifest -Raw | ConvertFrom-Json -AsHashtable
    if ($catalog.schema_version -ne 1 -or $catalog.registry -cne 'LegionRustOfficialPlugins' -or $catalog.key_id -cne 'plugin-key-1') {
        throw 'Existing signed catalog uses a different registry or schema.'
    }
}
$older = @($catalog.plugins | Where-Object id -CEQ $id)
$releases = @()
if ($older.Count -gt 1) { throw 'Duplicate plugin in existing catalog.' }
if ($older.Count -eq 1) {
    if ([version]$older[0].latest_version -gt $version -or $older[0].trust_tier -cne $package.trust_tier) {
        throw 'Plugin release would downgrade an existing version or change its trust tier.'
    }
    $releases = @($older[0].releases | Where-Object version -CNE $package.version)
}
$release = [ordered]@{
    version=$package.version; min_host_version=$package.host_version; max_host_version=$package.host_version
    min_app_version=$descriptor.min_app_version; platforms=@($descriptor.platforms)
    declared_permissions=@($package.declared_permissions)
    archive_asset=$archive; archive_url="$repo/releases/download/$tag/$archive"
    archive_size=(Get-Item -LiteralPath $asset).Length; archive_sha256=(Get-Sha256 $asset)
    package_manifest_url="$repo/releases/download/$tag/package.json"
    package_sig_url="$repo/releases/download/$tag/package.sig"
    changelog_url="$repo/releases/tag/$tag"
}
$plugin = [ordered]@{
    id=$id; name=$descriptor.name; trust_tier=$package.trust_tier; publisher=$package.publisher
    author=$descriptor.author; repo_url="$repo/tree/main/plugins/$($package.trust_tier)/$id"
    summary=$descriptor.summary; kind=$package.kind; latest_version=$package.version
    releases=@(@($release) + $releases | Sort-Object -Descending { [version]$_.version } | Select-Object -First 32)
}
$catalog.generated_at = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
$catalog.plugins = @(@($catalog.plugins | Where-Object id -CNE $id) + @($plugin) | Sort-Object id)
$dist = (New-Item -Path $Output -ItemType Directory -Force).FullName
$manifest = Join-Path $dist 'catalog.json'
Write-JsonFile $manifest $catalog
if (!(Test-Json -LiteralPath $manifest -SchemaFile "$PSScriptRoot/../schemas/catalog.schema.json")) { throw 'Catalog schema validation failed.' }
if ((Get-Item -LiteralPath $manifest).Length -gt 256KB) { throw 'Catalog exceeds client metadata budget.' }
if (!$Unsigned) { Protect-PluginDocument $manifest (Join-Path $dist 'catalog.sig') $OpenSSL }
