# Build LegionAgent and LegionCLI before running. Uses a private mock pipe and a sleeping fixture.
param(
    [string]$BinDir = 'target/debug',
    [string]$WorkRoot = (Join-Path ([IO.Path]::GetTempPath()) 'LegionRust-scheduler-smoke'),
    [switch]$DesktopEditor
)
$ErrorActionPreference = 'Stop'
$bin = (Resolve-Path -LiteralPath $BinDir).Path
$agentExe = Join-Path $bin 'LegionAgent.exe'
$cliExe = Join-Path $bin 'LegionCLI.exe'
if (!(Test-Path -LiteralPath $agentExe) -or !(Test-Path -LiteralPath $cliExe)) { throw 'Build LegionAgent and LegionCLI first.' }
$instance = 'wpg4-' + [Guid]::NewGuid().ToString('N')
$dir = (New-Item -ItemType Directory -Path (Join-Path $WorkRoot $instance) -Force).FullName
$cfg = Join-Path $dir 'game_scheduler.mock.toml'
$fixtureExe = Join-Path $dir 'legion-mock-game.exe'
$stopFile = Join-Path $dir 'game.stop'
$oldInstance = $env:LEGION_MOCK_INSTANCE
$oldLogLevel = $env:RUST_LOG
$agent = $null
$fixture = $null
$desktopTest = $null

function Assert-That([bool]$Condition, [string]$Message) {
    if (!$Condition) { throw $Message }
}
function Invoke-Cli([string[]]$CliArgs) {
    $json = & $cliExe --mock @CliArgs
    if ($LASTEXITCODE -ne 0) { throw "Mock CLI failed: $CliArgs" }
    return ($json | ConvertFrom-Json)
}
function Wait-Phase([string]$Kind) {
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        $state = Invoke-Cli @('game-status')
        if ($state.phase.kind -eq $Kind) { return $state }
        Start-Sleep -Milliseconds 80
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Expected phase $Kind; got $($state.phase.kind)."
}
function Start-MockAgent([string]$Log, [string]$Power = 'ac') {
    $arguments = @('--mock', '--mock-power', $Power, '--mock-game-dir', ('"{0}"' -f $dir), '--automation', ('"{0}"' -f (Join-Path $dir 'automation.mock.toml')))
    Start-Process -FilePath $agentExe -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardError $Log
}

try {
    if ($DesktopEditor) {
        # Build the test before starting the private Agent so no Agent executable is in use.
        $artifacts = & cargo test -p legion-ui --offline --locked --no-run --message-format=json
        if ($LASTEXITCODE -ne 0) { throw 'Failed to build the desktop game scheduler IPC smoke test.' }
        $desktopTest = $artifacts | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object {
            $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'legion_ui' -and $_.executable
        } | Select-Object -ExpandProperty executable -First 1
        if (!$desktopTest) { throw 'Desktop game scheduler test executable was not found.' }
    }
    $env:LEGION_MOCK_INSTANCE = $instance
    $env:RUST_LOG = 'info'
    @'
enabled = false
restore_delay_seconds = 2
[detection]
poll_interval_ms = 500
use_game_config_store = false
[default_profile]
target_mode = { kind = "performance" }
fn_lock = "enable"
[[profiles]]
id = "mock-game"
name = "Legion Mock Game"
match_target = { type = "executable", value = "legion-mock-game.exe" }
'@ | Set-Content -LiteralPath $cfg -Encoding utf8NoBOM
    $source = Join-Path $dir 'fixture.rs'
    @'
#![windows_subsystem = "windows"]
fn main() {
    let stop = std::env::args_os().nth(1).unwrap();
    let start = std::time::Instant::now();
    while !std::path::Path::new(&stop).exists() && start.elapsed().as_secs() < 45 {
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
}
'@ | Set-Content -LiteralPath $source -Encoding utf8NoBOM
    & rustc $source -C debuginfo=0 -o $fixtureExe
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the fixture.' }
    $agent = Start-MockAgent (Join-Path $dir 'agent.stderr.txt')
    $null = Wait-Phase 'disabled'
    $baseline = Invoke-Cli @('status')
    $state = Invoke-Cli @('game-scheduler', 'on')
    Assert-That ($state.enabled -and $state.config_revision -eq 1 -and $state.phase.kind -eq 'idle') 'Enable/config revision did not round-trip.'
    $discovery = @(Invoke-Cli @('game-discover'))
    Assert-That ($discovery.Count -eq 1 -and $discovery[0].executable -eq 'legion-mock-game.exe') 'Mock discovery did not return its typed result.'
    $null = Invoke-Cli @('game-popup-test')
    $cleaned = Invoke-Cli @('memory-clean')
    Assert-That ($cleaned.last_memory_reclaimed_mb -eq 64) 'Mock working set cleanup did not report 64 MB.'
    $cleaned = Invoke-Cli @('memory-clean', '--standby')
    Assert-That ($cleaned.recent_events[-1] -eq 'Memory cleanup skipped: cooldown') 'Manual cleanup did not share the cooldown.'

    $state = Invoke-Cli @('game-scheduler', 'pause')
    Assert-That ($state.paused) 'Explicit pause did not latch.'
    $fixture = Start-Process -FilePath $fixtureExe -ArgumentList ('"{0}"' -f $stopFile) -WindowStyle Hidden -PassThru
    Start-Sleep -Milliseconds 800
    $paused = Invoke-Cli @('status')
    Assert-That ($paused.extensions.game_scheduler.paused -and $paused.performance_mode -eq $baseline.performance_mode) 'A paused scheduler applied a new profile.'
    $null = Invoke-Cli @('game-scheduler', 'resume')
    $active = Wait-Phase 'active'
    $boost = Invoke-Cli @('status')
    Assert-That ($active.active_games[0].executable -eq 'legion-mock-game.exe' -and $boost.performance_mode -eq 'performance') 'Fixture did not activate the Mock performance profile.'
    Assert-That (Test-Path -LiteralPath (Join-Path $dir 'game_session.mock.json')) 'Missing session journal after activation.'
    $null = New-Item -ItemType File -Path $stopFile
    if (!$fixture.WaitForExit(3000)) { throw 'Fixture did not exit.' }
    $null = Wait-Phase 'restore_pending'
    $restored = Wait-Phase 'idle'
    Assert-That ((Invoke-Cli @('status')).performance_mode -eq $baseline.performance_mode) 'Mock performance baseline was not restored.'
    Assert-That (!(Test-Path -LiteralPath (Join-Path $dir 'game_session.mock.json'))) 'Completed session journal was not removed.'
    Assert-That ($restored.recent_events -contains 'Game session ended') 'Restore was not reported.'

    # A manual CLI mode change is forwarded to the scheduler and survives game exit.
    $stopFile = Join-Path $dir 'game-manual.stop'
    $fixture = Start-Process -FilePath $fixtureExe -ArgumentList ('"{0}"' -f $stopFile) -WindowStyle Hidden -PassThru
    $null = Wait-Phase 'active'
    $null = Invoke-Cli @('set-mode', 'quiet')
    $null = Wait-Phase 'paused_by_user'
    $null = New-Item -ItemType File -Path $stopFile
    if (!$fixture.WaitForExit(3000)) { throw 'Manual override fixture did not exit.' }
    $null = Wait-Phase 'idle'
    Assert-That ((Invoke-Cli @('status')).performance_mode -eq 'quiet') 'Restore overwrote a manual mode override.'

    # Restart this mock only, proving config persistence and standby cleanup with a fresh cooldown.
    Stop-Process -InputObject $agent
    if (!$agent.WaitForExit(3000)) { throw 'Mock Agent did not exit.' }
    $agent = Start-MockAgent (Join-Path $dir 'agent-restarted.stderr.txt') 'battery'
    $state = Wait-Phase 'idle'
    Assert-That ($state.enabled) 'Enabled configuration was not loaded on restart.'
    $cleaned = Invoke-Cli @('memory-clean', '--standby')
    Assert-That ($cleaned.last_memory_reclaimed_mb -eq 192) 'Mock standby cleanup did not report 192 MB.'
    $stopFile = Join-Path $dir 'game-battery.stop'
    $fixture = Start-Process -FilePath $fixtureExe -ArgumentList ('"{0}"' -f $stopFile) -WindowStyle Hidden -PassThru
    $battery = Wait-Phase 'active'
    Assert-That ($battery.power_blocked -and (Invoke-Cli @('status')).performance_mode -ne 'performance') 'Mock battery allowed the performance profile.'
    $null = New-Item -ItemType File -Path $stopFile
    if (!$fixture.WaitForExit(3000)) { throw 'Battery fixture did not exit.' }
    $state = Invoke-Cli @('game-scheduler', 'off')
    Assert-That (!$state.enabled -and $state.phase.kind -eq 'disabled') 'Disable did not round-trip.'

    if ($DesktopEditor) {
        & $desktopTest game_editor_mock_ipc --ignored
        if ($LASTEXITCODE -ne 0) { throw 'Desktop game scheduler IPC smoke test failed.' }

        Stop-Process -InputObject $agent
        if (!$agent.WaitForExit(3000)) { throw 'Mock Agent did not exit before reloading the scanned game.' }
        $agent = Start-MockAgent (Join-Path $dir 'agent-scanned.stderr.txt')
        $null = Wait-Phase 'disabled'
        $null = Invoke-Cli @('game-scheduler', 'on')
        $stopFile = Join-Path $dir 'game-scanned.stop'
        $fixture = Start-Process -FilePath $fixtureExe -ArgumentList ('"{0}"' -f $stopFile) -WindowStyle Hidden -PassThru
        $active = Wait-Phase 'active'
        Assert-That ($active.active_profile_name -eq 'WP-G5 scanned game') 'The scanned game did not schedule after restarting the Agent.'
        $null = New-Item -ItemType File -Path $stopFile
        if (!$fixture.WaitForExit(3000)) { throw 'Scanned game fixture did not exit.' }
    }

    Stop-Process -InputObject $agent
    if (!$agent.WaitForExit(3000)) { throw 'Mock Agent did not exit.' }
    $broken = 'enabled = [not-valid'
    Set-Content -LiteralPath $cfg -Value $broken -Encoding utf8NoBOM
    $agent = Start-MockAgent (Join-Path $dir 'agent-malformed.stderr.txt')
    $null = Wait-Phase 'disabled'
    Assert-That ((Get-Content -LiteralPath $cfg) -eq $broken) 'Invalid config was unexpectedly overwritten.'
    Assert-That ((Invoke-Cli @('status')).mock) 'Malformed scheduler config broke Mock hardware IPC.'
    Write-Output "WP-G4 mock smoke passed: $dir"
} finally {
    if ($fixture -and !$fixture.HasExited) { Stop-Process -InputObject $fixture }
    if ($agent -and !$agent.HasExited) { Stop-Process -InputObject $agent }
    $env:LEGION_MOCK_INSTANCE = $oldInstance
    $env:RUST_LOG = $oldLogLevel
}
