[CmdletBinding()]
param(
    [Parameter(Mandatory)][guid]$AppId,
    [string]$Compiler = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    [string]$Output = 'target/dist',
    [switch]$PublicRelease
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $metadata = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not read the Cargo version.' }
    $version = ($metadata.packages | Where-Object name -eq 'legion-desktop').version
    $bin = (Resolve-Path 'target/x86_64-pc-windows-msvc/release').Path
    foreach ($name in @('LegionUI.exe', 'LegionAgent.exe', 'LegionCLI.exe')) {
        if (!(Test-Path -LiteralPath (Join-Path $bin $name) -PathType Leaf)) {
            throw "Missing release executable $name."
        }
    }
    if ($PublicRelease -and !(Test-Path -LiteralPath 'LICENSE' -PathType Leaf)) {
        throw 'A finalized repository LICENSE is required for public release.'
    }
    if ($AppId -eq [guid]::Empty) { throw 'AppId must be a stable, nonempty GUID.' }
    $outputDir = (New-Item -ItemType Directory -Force -Path $Output).FullName
    $notices = Join-Path $outputDir ('notices-' + [guid]::NewGuid().ToString('N'))
    try {
        $env:CARGO_HOME = Join-Path $root '.cargo-cache'
        & "$PSScriptRoot/collect-notices.ps1" -Directory $notices -Compiler $Compiler
        & $Compiler "/DProductVersion=$version" "/DProductAppId=$($AppId.ToString('D'))" "/DBinDir=$bin" "/DRepoRoot=$root" "/DNoticesDir=$notices" "/O$outputDir" 'installer/legion.iss'
        if ($LASTEXITCODE -ne 0) { throw 'Inno Setup compilation failed.' }
    } finally {
        if (Test-Path -LiteralPath $notices -PathType Container) {
            Remove-Item -LiteralPath $notices -Recurse -Force
        }
    }
    Get-Item -LiteralPath (Join-Path $outputDir 'Legion-Setup.exe')
} finally {
    Pop-Location
}
