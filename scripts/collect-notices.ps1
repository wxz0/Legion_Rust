[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][string]$Compiler
)

$ErrorActionPreference = 'Stop'
$metadata = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json -AsHashtable
if ($LASTEXITCODE -ne 0) { throw 'Could not resolve the Windows dependency set.' }
$packages = @{}
$nodes = @{}
foreach ($package in $metadata.packages) { $packages[$package.id] = $package }
foreach ($node in $metadata.resolve.nodes) { $nodes[$node.id] = $node }

$productPackages = @('legion-desktop', 'legion-agent', 'legion-cli')
$pending = [Collections.Generic.Queue[string]]::new()
foreach ($id in $metadata.workspace_members) {
    if ($packages[$id].name -in $productPackages) { $pending.Enqueue($id) }
}
$seen = [Collections.Generic.HashSet[string]]::new()
while ($pending.Count -gt 0) {
    $id = $pending.Dequeue()
    if ($seen.Add($id)) {
        foreach ($dep in $nodes[$id].deps) {
            if ($dep.dep_kinds | Where-Object { $_.kind -ne 'dev' }) { $pending.Enqueue($dep.pkg) }
        }
    }
}

New-Item -ItemType Directory -Force -Path $Directory | Out-Null
$lines = @('# Windows release dependency notices', '', '| Package | Declared license |', '| --- | --- |')
$external = $seen | ForEach-Object { $packages[$_] } | Where-Object source | Sort-Object name, version
foreach ($package in $external) {
    $base = Split-Path -Parent $package.manifest_path
    $label = "$($package.name)-$($package.version)"
    $license = $package.license
    if (!$license) { $license = $package.license_file }
    $lines += "| $label | $($license -replace '\|', '\|') |"
    $files = @(Get-ChildItem -LiteralPath $base -File | Where-Object {
        $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE|UNLICENSE)([_.-]|$)'
    })
    if ($package.license_file) {
        $files += Get-Item -LiteralPath (Join-Path $base $package.license_file)
    }
    $licenses = Join-Path $base 'LICENSES'
    if (Test-Path -LiteralPath $licenses -PathType Container) {
        $files += Get-ChildItem -LiteralPath $licenses -File -Recurse
    }
    foreach ($file in ($files | Sort-Object FullName -Unique)) {
        $relative = [IO.Path]::GetRelativePath($base, $file.FullName)
        $copy = Join-Path (Join-Path $Directory $label) $relative
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $copy) | Out-Null
        Copy-Item -LiteralPath $file.FullName -Destination $copy
    }
}
[IO.File]::WriteAllLines((Join-Path $Directory 'DEPENDENCIES.md'), [string[]]$lines)
$innoLicense = Join-Path (Split-Path -Parent (Resolve-Path -LiteralPath $Compiler).Path) 'license.txt'
Copy-Item -LiteralPath $innoLicense -Destination (Join-Path $Directory 'Inno-Setup-LICENSE.txt')
