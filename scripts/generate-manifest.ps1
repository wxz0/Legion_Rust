[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$')][string]$Repository,
    [Parameter(Mandatory)][string]$Directory,
    [string]$PublishedAt = (Get-Date).ToUniversalTime().ToString('yyyy-MM-dd', [Globalization.CultureInfo]::InvariantCulture),
    [string]$Summary = '',
    [string[]]$Highlights = @(),
    [string]$NotesFile = ''
)

$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
    throw 'The stable update channel requires a numeric X.Y.Z version.'
}

if ($NotesFile -and (Test-Path -LiteralPath $NotesFile -PathType Leaf)) {
    $paragraph = [Collections.Generic.List[string]]::new()
    $bullets = [Collections.Generic.List[string]]::new()
    $paragraphComplete = $false
    $fence = ''
    $notesPath = (Resolve-Path -LiteralPath $NotesFile).Path
    foreach ($line in [IO.File]::ReadLines($notesPath, [Text.Encoding]::UTF8)) {
        $text = $line.Trim()
        if ($fence) {
            if ($text.StartsWith($fence) -and $text.Trim($fence[0]).Length -eq 0) {
                $fence = ''
            }
            continue
        }
        if ($text -match '^(`{3,}|~{3,})') {
            $fence = $Matches[1]
            $paragraphComplete = $paragraph.Count -gt 0
        } elseif ($text -match '^[-*]\s+(.+)$') {
            $bullets.Add($Matches[1])
            $paragraphComplete = $paragraph.Count -gt 0
        } elseif (!$text -or $text -match '^#{1,6}(\s|$)') {
            $paragraphComplete = $paragraph.Count -gt 0
        } elseif (!$paragraphComplete) {
            $paragraph.Add($text)
        }
    }
    if (!$PSBoundParameters.ContainsKey('Summary')) { $Summary = $paragraph -join ' ' }
    if (!$PSBoundParameters.ContainsKey('Highlights')) { $Highlights = $bullets.ToArray() }
}

function Get-PreviewText {
    param([string]$Text, [int]$Limit, [string]$Field, [switch]$Multiline)
    $trimmed = $Text.Trim()
    $controls = if ($Multiline) { $Text.Replace("`n", '') } else { $Text }
    $scalarCount = [regex]::Matches($trimmed, '[\uD800-\uDBFF][\uDC00-\uDFFF]|[\s\S]').Count
    if ($scalarCount -gt $Limit -or $controls -match '\p{Cc}') {
        throw "$Field must be at most $Limit characters and contain no unsupported control characters."
    }
    $trimmed
}

$PublishedAt = Get-PreviewText -Text $PublishedAt -Limit 32 -Field 'PublishedAt'
$Summary = Get-PreviewText -Text $Summary -Limit 240 -Field 'Summary' -Multiline
$Highlights = @(
    foreach ($item in $Highlights) {
        $text = Get-PreviewText -Text $item -Limit 200 -Field 'Highlights item'
        if ($text) { $text }
    }
)
if ($Highlights.Count -gt 24) { throw 'Highlights must contain at most 24 items.' }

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
    published_at = $PublishedAt
    summary = $Summary
    highlights = @($Highlights)
    installer = [ordered]@{
        name = $asset.Name
        url = "$base/download/$tag/$($asset.Name)"
        size = $asset.Length
        sha256 = $sha256
    }
}
[IO.File]::WriteAllText(
    (Join-Path $directoryPath 'update.json'),
    ($manifest | ConvertTo-Json -Depth 5) + "`n",
    [Text.UTF8Encoding]::new($false)
)
