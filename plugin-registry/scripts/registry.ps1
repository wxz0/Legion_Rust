$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

function Write-JsonFile($Path, $Object) {
    [IO.File]::WriteAllText($Path, (ConvertTo-Json -InputObject $Object -Depth 20 -Compress) + "`n")
}

function Get-Sha256($Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-PluginFiles($Directory) {
    $base = (Resolve-Path -LiteralPath $Directory).Path
    $root = Get-Item -LiteralPath $base
    if ($root.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Plugin root is redirected.' }
    $paths = [Collections.Generic.SortedDictionary[string, string]]::new([StringComparer]::Ordinal)
    $caseFolded = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    $size = 0
    foreach ($item in (Get-ChildItem -LiteralPath $base -Recurse -Force)) {
        $path = [IO.Path]::GetRelativePath($base, $item.FullName).Replace('\', '/')
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Redirected plugin entry: $path" }
        if ($path -match '^(tests/|CHANGELOG\.md$)') { continue }
        if ($path.Length -gt 240 -or ($path -split '/' | Where-Object {
            $_ -notmatch '^[a-zA-Z0-9._-]+$' -or $_.EndsWith('.') -or
            $_ -match '^(CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])(?:\.|$)'
        }) -or !$caseFolded.Add($path)) { throw "Invalid or conflicting plugin path: $path" }
        if ($item.PSIsContainer) { continue }
        if ($path -notmatch '\.(lua|toml|json|md)$' -or $path -match '^package\.json$' -or $item.Length -gt 256KB) {
            throw "Unsupported plugin entry: $path"
        }
        $source = $utf8.GetString([IO.File]::ReadAllBytes($item.FullName))
        if ($source -match '[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]') { throw "Non-text plugin entry: $path" }
        if ($path -match '\.lua$' -and ($source -split '\r?\n' | Where-Object { $_.Length -gt 360 })) {
            throw "Lua source contains lines too long for review: $path"
        }
        $paths.Add($path, $item.FullName)
        $size += $item.Length
    }
    if ($paths.Count -gt 64 -or $size -gt 4MB -or !$paths.ContainsKey('manifest.toml') -or !$paths.ContainsKey('plugin.lua')) {
        throw 'Plugin is missing its entry point or exceeds the package budget.'
    }
    return ,$paths
}

function With-PluginPublicKey($OpenSSL, $Invoke) {
    if ($env:LEGION_PLUGIN_PUBLIC_KEY -notmatch '^[0-9a-fA-F]{64}$') { throw 'Configure LEGION_PLUGIN_PUBLIC_KEY.' }
    $temp = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('legion-plugin-' + [guid]::NewGuid().ToString('N')))
    $public = Join-Path $temp.FullName 'plugin.der'
    $private = Join-Path $temp.FullName 'plugin.pem'
    try {
        [IO.File]::WriteAllBytes($public, [Convert]::FromHexString('302A300506032B6570032100' + $env:LEGION_PLUGIN_PUBLIC_KEY))
        & $Invoke $public $private $OpenSSL
    } finally {
        Remove-Item -LiteralPath $public,$private -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $temp.FullName -Force
    }
}

function Protect-PluginDocument($Document, $Signature, $OpenSSL) {
    if ([string]::IsNullOrWhiteSpace($env:LEGION_PLUGIN_SIGNING_KEY)) { throw 'Missing protected plugin signing secret.' }
    With-PluginPublicKey $OpenSSL {
        param($Public, $Private, $Exe)
        [IO.File]::WriteAllText($Private, $env:LEGION_PLUGIN_SIGNING_KEY)
        & $Exe pkeyutl -sign -rawin -inkey $Private -in $Document -out $Signature
        if ((Get-Item -LiteralPath $Signature).Length -ne 64) { throw 'Expected a raw Ed25519 signature.' }
        & $Exe pkeyutl -verify -rawin -pubin -keyform DER -inkey $Public -in $Document -sigfile $Signature | Out-Host
    }
}

function Test-PluginSignature($Document, $Signature, $OpenSSL) {
    With-PluginPublicKey $OpenSSL {
        param($Public, $Private, $Exe)
        if ((Get-Item -LiteralPath $Signature).Length -ne 64) { throw 'Expected a raw Ed25519 signature.' }
        & $Exe pkeyutl -verify -rawin -pubin -keyform DER -inkey $Public -in $Document -sigfile $Signature | Out-Host
    }
}
