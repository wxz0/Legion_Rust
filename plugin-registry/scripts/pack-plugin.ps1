[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][string]$CLI,
    [Parameter(Mandatory)][string]$Output,
    [string]$Publisher = 'Legion Rust Official',
    [string]$OpenSSL = 'openssl',
    [switch]$Sign
)

. "$PSScriptRoot/registry.ps1"
$files = Get-PluginFiles $Directory
$dist = (New-Item -Path $Output -ItemType Directory -Force).FullName
$temp = New-Item -ItemType Directory -Path (Join-Path $dist ('validate-' + [guid]::NewGuid().ToString('N')))
try {
    foreach ($name in $files.Keys) {
        $copy = Join-Path $temp.FullName $name
        New-Item -Path (Split-Path -Parent $copy) -ItemType Directory -Force | Out-Null
        Copy-Item -LiteralPath $files[$name] -Destination $copy
    }
    $plugin = & $CLI plugin-validate $temp.FullName --json | ConvertFrom-Json
    if ($plugin.id -cne (Split-Path -Leaf (Resolve-Path -LiteralPath $Directory).Path) -or
        $plugin.version -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$' -or
        $plugin.trust_tier -cnotin @('official','community')) { throw 'Plugin id, version or trust tier is invalid.' }
    $archive = Join-Path $dist "$($plugin.id)-$($plugin.version).zip"
    $zip = [IO.Compression.ZipFile]::Open($archive, [IO.Compression.ZipArchiveMode]::Create)
    try {
        $entries = foreach ($name in $files.Keys) {
            $path = Join-Path $temp.FullName $name
            $entry = $zip.CreateEntry($name, [IO.Compression.CompressionLevel]::Optimal)
            $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $entry.ExternalAttributes = 0
            $stream = $entry.Open()
            try {
                $bytes = [IO.File]::ReadAllBytes($path)
                $stream.Write($bytes, 0, $bytes.Length)
            } finally {
                $stream.Dispose()
            }
            [ordered]@{ path=$name; sha256=(Get-Sha256 $path); size=(Get-Item -LiteralPath $path).Length }
        }
    } finally {
        $zip.Dispose()
    }
    if ((Get-Item -LiteralPath $archive).Length -gt 2MB) { throw 'Compressed package exceeds 2 MiB.' }
    $document = Join-Path $dist 'package.json'
    $signature = Join-Path $dist 'package.sig'
    Write-JsonFile $document ([ordered]@{
        schema_version=1; product='LegionRust'; id=$plugin.id; version=$plugin.version
        host_version=$plugin.host_version; kind=$plugin.kind; trust_tier=$plugin.trust_tier
        publisher=$Publisher; key_id='plugin-key-1'; declared_permissions=@($plugin.permissions)
        entry='plugin.lua'; files=@($entries)
    })
    if (!(Test-Json -LiteralPath $document -SchemaFile "$PSScriptRoot/../schemas/package.schema.json")) { throw 'Package schema validation failed.' }
    if ($Sign) { Protect-PluginDocument $document $signature $OpenSSL }
    $plugin
} finally {
    if ((Split-Path -Parent $temp.FullName) -eq $dist) {
        Remove-Item -LiteralPath $temp.FullName -Recurse -Force
    }
}
