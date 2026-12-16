[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$')][string]$Repository,
    [Parameter(Mandatory)][string]$Directory
)

$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
    throw 'The stable update channel requires a numeric X.Y.Z version.'
}
$directoryPath = (Resolve-Path -LiteralPath $Directory).Path
$asset = Get-Item -LiteralPath (Join-Path $directoryPath 'Legion-Setup.exe')
$sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $asset.FullName).Hash.ToLowerInvariant()
$tag = "v$Version"
$base = "https://github.com/$Repository/releases"
$manifest = [ordered]@{
    schema_version = 1
    product = 'LegionRust'
    key_id = 'release-key-1'
    version = $Version
    notes_url = "$base/tag/$tag"
    installer = [ordered]@{
        name = $asset.Name
        url = "$base/download/$tag/$($asset.Name)"
        size = $asset.Length
        sha256 = $sha256
    }
}
[IO.File]::WriteAllText((Join-Path $directoryPath 'update.json'), ($manifest | ConvertTo-Json -Depth 5) + "`n")
