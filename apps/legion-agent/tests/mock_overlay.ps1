# Run after building LegionAgent and LegionCLI. Uses a private Mock pipe and directory.
param(
    [string]$BinDir = 'target/dev-overlay/release',
    [string]$WorkRoot = 'target/dev-overlay/mock-overlay'
)
$ErrorActionPreference = 'Stop'
$bin = (Resolve-Path -LiteralPath $BinDir).Path
$agentExe = Join-Path $bin 'LegionAgent.exe'
$cliExe = Join-Path $bin 'LegionCLI.exe'
$instance = 'overlay-' + [Guid]::NewGuid().ToString('N')
$dir = (New-Item -ItemType Directory -Path (Join-Path $WorkRoot $instance) -Force).FullName
$plugins = (New-Item -ItemType Directory -Path (Join-Path $dir 'plugins')).FullName
$fixtureName = "$instance.exe"
$fixtureExe = Join-Path $dir $fixtureName
$stopFile = Join-Path $dir 'game.stop'
$oldInstance = $env:LEGION_MOCK_INSTANCE
$agent = $null
$fixture = $null

function Assert-That([bool]$Condition, [string]$Message) {
    if (!$Condition) { throw $Message }
}

function Invoke-Cli([string[]]$ArgsList) {
    $result = & $cliExe --mock @ArgsList
    if ($LASTEXITCODE -ne 0) { throw "Mock CLI failed: $ArgsList" }
    return ($result | ConvertFrom-Json)
}

function Start-MockAgent([string]$Log) {
    $arguments = @(
        '--mock', '--mock-power', 'ac', '--mock-game-dir', ('"{0}"' -f $dir),
        '--automation', ('"{0}"' -f (Join-Path $dir 'automation.mock.toml')),
        '--plugins', ('"{0}"' -f $plugins)
    )
    Start-Process -FilePath $agentExe -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardError $Log
}

function Wait-Snapshot([scriptblock]$Ready) {
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        $result = & $cliExe --mock status 2>$null
        if ($LASTEXITCODE -eq 0) {
            $snapshot = $result | ConvertFrom-Json
            if (& $Ready $snapshot) { return $snapshot }
        }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Mock state did not converge: $Ready"
}

try {
    $env:LEGION_MOCK_INSTANCE = $instance
    @"
enabled = true
restore_delay_seconds = 2
[detection]
poll_interval_ms = 500
use_game_config_store = false
[popup]
enabled = false
[[profiles]]
id = "overlay-fixture"
name = "Overlay Mock Game"
match_target = { type = "executable", value = "$fixtureName" }
"@ | Set-Content -LiteralPath (Join-Path $dir 'game_scheduler.mock.toml') -Encoding utf8NoBOM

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
    $initial = Wait-Snapshot { param($s) $null -ne $s.extensions.overlay }
    Assert-That (!$initial.extensions.overlay.enabled -and $null -eq $initial.telemetry.cpu_mhz) 'The default hidden overlay sampled telemetry.'

    $shown = Invoke-Cli @('overlay', 'show')
    Assert-That ($shown.enabled -and $shown.visible -and $shown.fps_active) 'Always mode did not start the overlay and simulated FPS.'
    $null = Wait-Snapshot { param($s) $null -ne $s.telemetry.gpu_power_mw }

    $gameOnly = Invoke-Cli @('overlay', 'mode', 'game')
    Assert-That ($gameOnly.enabled -and !$gameOnly.visible -and !$gameOnly.fps_active) 'Game-only mode did not suspend the overlay.'
    $null = Invoke-Cli @('overlay', 'layout', 'vertical')
    $null = Wait-Snapshot { param($s) $null -eq $s.telemetry.cpu_mhz -and $null -eq $s.telemetry.gpu_power_mw }

    $fixture = Start-Process -FilePath $fixtureExe -ArgumentList ('"{0}"' -f $stopFile) -WindowStyle Hidden -PassThru
    $null = Wait-Snapshot { param($s)
        $s.extensions.game_scheduler.phase.kind -eq 'active' -and
        $s.extensions.overlay.visible -and $s.extensions.overlay.fps_active -and
        $null -ne $s.telemetry.cpu_mhz
    }

    $null = New-Item -ItemType File -Path $stopFile
    if (!$fixture.WaitForExit(3000)) { throw 'Fixture did not exit.' }
    $null = Wait-Snapshot { param($s)
        $s.extensions.game_scheduler.phase.kind -ne 'active' -and
        !$s.extensions.overlay.visible -and !$s.extensions.overlay.fps_active -and
        $null -eq $s.telemetry.cpu_mhz -and $null -eq $s.telemetry.gpu_power_mw
    }

    Stop-Process -InputObject $agent
    if (!$agent.WaitForExit(3000)) { throw 'Mock Agent did not exit.' }
    $agent = Start-MockAgent (Join-Path $dir 'agent-restarted.stderr.txt')
    $restored = Wait-Snapshot { param($s) $null -ne $s.extensions.overlay }
    Assert-That ($restored.extensions.overlay.enabled -and !$restored.extensions.overlay.visible) 'Game-only configuration was not restored.'
    $vertical = Invoke-Cli @('overlay', 'layout', 'vertical')
    Assert-That ($vertical.config_revision -eq 0) 'The restarted Agent did not load the vertical layout.'
    $always = Invoke-Cli @('overlay', 'mode', 'always')
    Assert-That ($always.visible -and $always.fps_active) 'Changing back to Always did not show the overlay.'
    $hidden = Invoke-Cli @('overlay', 'hide')
    Assert-That (!$hidden.enabled -and !$hidden.visible -and !$hidden.fps_active) 'Hide did not stop the overlay.'
    $null = Wait-Snapshot { param($s) $null -eq $s.telemetry.cpu_mhz -and $null -eq $s.telemetry.gpu_power_mw }
    "Overlay Mock smoke passed ($dir)"
} finally {
    foreach ($process in @($fixture, $agent)) {
        if ($null -ne $process -and !$process.HasExited) {
            Stop-Process -InputObject $process
        }
    }
    $env:LEGION_MOCK_INSTANCE = $oldInstance
}
