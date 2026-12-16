[CmdletBinding()]
param([string]$Target = 'x86_64-pc-windows-msvc')

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if ($Target -ne 'x86_64-pc-windows-msvc') { throw 'The installer currently supports Windows x64 MSVC builds.' }

Push-Location $root
try {
    $env:CARGO_HOME = Join-Path $root '.cargo-cache'
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-C target-feature=+crt-static'
    cargo build --locked --release --target $Target -p legion-desktop -p legion-agent -p legion-cli
    if ($LASTEXITCODE -ne 0) { throw 'Cargo release build failed.' }
} finally {
    Pop-Location
}
