[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$Repository,
    [string]$Directory = 'target/dist',
    [string]$OpenSSL = 'openssl',
    [switch]$Publish,
    [string]$PublishedAt,
    [string]$Summary,
    [string[]]$Highlights,
    [string]$NotesFile
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $meta = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not read the Cargo version.' }
    $version = ($meta.packages | Where-Object name -eq 'legion-desktop').version
    if ($Tag -cne "v$version") { throw 'The release tag must match the Cargo version.' }
    if ($env:LEGION_RELEASE_PUBLIC_KEY -notmatch '^[0-9a-fA-F]{64}$' -or
        $env:LEGION_PLUGIN_PUBLIC_KEY -notmatch '^[0-9a-fA-F]{64}$' -or
        $env:LEGION_RELEASE_PUBLIC_KEY -eq $env:LEGION_PLUGIN_PUBLIC_KEY) {
        throw 'Configure the two distinct production Ed25519 public keys.'
    }
    if ([string]::IsNullOrWhiteSpace($env:LEGION_RELEASE_SIGNING_KEY)) {
        throw 'The protected release environment must provide LEGION_RELEASE_SIGNING_KEY.'
    }
    if (!(Test-Path -LiteralPath 'LICENSE' -PathType Leaf)) { throw 'Public release requires LICENSE.' }

    $preview = @{}
    foreach ($name in @('PublishedAt', 'Summary', 'Highlights', 'NotesFile')) {
        if ($PSBoundParameters.ContainsKey($name)) { $preview[$name] = $PSBoundParameters[$name] }
    }
    if (!$preview.ContainsKey('NotesFile')) {
        $defaultNotes = Join-Path 'release-notes' "$Tag.md"
        if (Test-Path -LiteralPath $defaultNotes -PathType Leaf) {
            $preview.NotesFile = $defaultNotes
        }
    }
    & "$PSScriptRoot/generate-manifest.ps1" -Version $version -Repository $Repository -Directory $Directory @preview
    $dist = (Resolve-Path -LiteralPath $Directory).Path
    $manifest = Join-Path $dist 'update.json'
    $signature = Join-Path $dist 'update.sig'
    $temp = Join-Path ([IO.Path]::GetTempPath()) ("legion-sign-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $temp | Out-Null
    $key = Join-Path $temp 'release.pem'
    $pub = Join-Path $temp 'release.der'
    try {
        [IO.File]::WriteAllText($key, $env:LEGION_RELEASE_SIGNING_KEY)
        & $OpenSSL pkey -in $key -pubout -outform DER -out $pub
        if ($LASTEXITCODE -ne 0) { throw 'Failed to read the Ed25519 signing key.' }
        $der = [IO.File]::ReadAllBytes($pub)
        $expected = '302A300506032B6570032100' + $env:LEGION_RELEASE_PUBLIC_KEY
        if ([Convert]::ToHexString($der) -ne $expected) { throw 'Release signing key does not match the embedded public key.' }
        & $OpenSSL pkeyutl -sign -rawin -inkey $key -in $manifest -out $signature
        if ($LASTEXITCODE -ne 0 -or (Get-Item -LiteralPath $signature).Length -ne 64) { throw 'Ed25519 signature creation failed.' }
        & $OpenSSL pkeyutl -verify -rawin -pubin -keyform DER -inkey $pub -in $manifest -sigfile $signature
        if ($LASTEXITCODE -ne 0) { throw 'Manifest signature could not be verified.' }
    } finally {
        Remove-Item -LiteralPath $key,$pub -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $temp -Force -ErrorAction SilentlyContinue
    }

    $names = @('Legion-Setup.exe', 'update.json', 'update.sig')
    $checksums = foreach ($name in $names) {
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $dist $name)).Hash.ToLowerInvariant()
        "$hash  $name"
    }
    $sums = Join-Path $dist 'SHA256SUMS.txt'
    [IO.File]::WriteAllLines($sums, $checksums)
    if (!$Publish) { return }

    $assets = $names | ForEach-Object { Join-Path $dist $_ }
    $notesArgs = @('--generate-notes')
    if ($preview.NotesFile -and (Test-Path -LiteralPath $preview.NotesFile -PathType Leaf)) {
        $notesArgs = @('--notes-file', $preview.NotesFile)
    }
    gh release create $Tag @assets $sums --repo $Repository --verify-tag --draft @notesArgs
    if ($LASTEXITCODE -ne 0) { throw 'Draft release creation failed.' }
    $verification = Join-Path $dist ('verify-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $verification | Out-Null
    gh release download $Tag --repo $Repository --dir $verification
    if ($LASTEXITCODE -ne 0) { throw 'Could not retrieve the draft attachments for verification.' }
    foreach ($name in ($names + 'SHA256SUMS.txt')) {
        if ((Get-FileHash -LiteralPath (Join-Path $verification $name)).Hash -ne
            (Get-FileHash -LiteralPath (Join-Path $dist $name)).Hash) {
            throw "Draft attachment differs from the verified artifact: $name"
        }
    }
    gh release edit $Tag --repo $Repository --draft=false --latest
    if ($LASTEXITCODE -ne 0) { throw 'Could not publish the verified draft release.' }
} finally {
    Pop-Location
}
