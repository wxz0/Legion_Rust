[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [string]$OpenSSL = 'openssl',
    [switch]$Unsigned
)

. "$PSScriptRoot/registry.ps1"
$document = Join-Path $Directory 'package.json'
if (!$Unsigned) { Test-PluginSignature $document (Join-Path $Directory 'package.sig') $OpenSSL }
$package = Get-Content -LiteralPath $document -Raw | ConvertFrom-Json
if ($package.schema_version -ne 1 -or $package.product -cne 'LegionRust' -or
    $package.key_id -cne 'plugin-key-1' -or $package.id -notmatch '^[a-z0-9]+(?:-[a-z0-9]+)*$' -or
    $package.version -notmatch '^\d+\.\d+\.\d+$' -or $package.files.Count -gt 64) {
    throw 'Invalid package manifest.'
}
$archive = Join-Path $Directory "$($package.id)-$($package.version).zip"
if ((Get-Item -LiteralPath $archive).Length -gt 2MB) { throw 'ZIP is too large.' }
$zip = [IO.Compression.ZipFile]::OpenRead($archive)
try {
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $length = 0
    if ($zip.Entries.Count -ne $package.files.Count) { throw 'ZIP entry count mismatch.' }
    foreach ($entry in $zip.Entries) {
        if (!$seen.Add($entry.FullName) -or ($entry.FullName -split '/' | Where-Object {
            $_ -notmatch '^[a-zA-Z0-9._-]+$' -or $_.EndsWith('.') -or
            $_ -match '^(CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])(?:\.|$)'
        }) -or $entry.FullName -notmatch '\.(lua|toml|json|md)$' -or
            $entry.ExternalAttributes -ne 0 -or $entry.Length -gt 256KB) {
            throw "Invalid ZIP entry: $($entry.FullName)"
        }
        $length += $entry.Length
        if ($length -gt 4MB) { throw 'Archive exceeds the expanded size limit.' }
        $file = @($package.files | Where-Object { $_.path -ceq $entry.FullName })
        $stream = $entry.Open()
        try {
            $hash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
            if ($file.Count -ne 1 -or $file[0].size -ne $entry.Length -or $file[0].sha256 -ne $hash) {
                throw "ZIP entry integrity mismatch: $($entry.FullName)"
            }
        } finally {
            $stream.Dispose()
        }
    }
} finally {
    $zip.Dispose()
}
