# kernway-agent — one click to work with an agent from anywhere (Windows).
#
#   Double-click kernway-agent.cmd, or:  powershell -ExecutionPolicy Bypass -File scripts\kernway-agent.ps1 [project-folder]
#
# It (1) registers kernway's MCP tools with Claude Code once (user scope),
# (2) starts kernway on the project (the folder given, else the one opened last)
# or reuses the running window, and (3) runs Claude Code Remote Control there
# with Claude in Chrome, continuing your previous conversation when there is one.
# Then open the Claude app (Code tab) or claude.ai/code on any device.
#
# Environment: KERNWAY_BIN (default <repo>\dist\kernway.exe), KERNWAY_CHROME=0,
# KERNWAY_PERMISSION (permission mode for new sessions), KERNWAY_DRY_RUN=1 (only print).
param([string]$Project = "")
$ErrorActionPreference = "Continue"

function Say($m) { Write-Host "> $m" -ForegroundColor Cyan }
function Fail($m) { Write-Host "x $m" -ForegroundColor Red; Read-Host "Press Enter to close"; exit 1 }
$dry = $env:KERNWAY_DRY_RUN -eq "1"
function Run([string]$exe, [string[]]$argv) {
    if ($dry) { Write-Host "  $ $exe $($argv -join ' ')"; $global:LASTEXITCODE = 1; return }
    & $exe @argv
}

$repo = Split-Path -Parent $PSScriptRoot
$kernway = if ($env:KERNWAY_BIN) { $env:KERNWAY_BIN } else { Join-Path $repo "dist\kernway.exe" }
if (-not (Get-Command claude -ErrorAction SilentlyContinue)) { Fail "Claude Code is not installed (https://claude.com/claude-code)" }
if (-not (Test-Path $kernway)) { Fail "kernway not found at $kernway - build it with build.cmd (or set KERNWAY_BIN)" }

# kernway's config dir: %APPDATA%\kernway (settings.txt remembers the last project)
$conf = if ($env:APPDATA) { Join-Path $env:APPDATA "kernway" } else { Join-Path $HOME ".config/kernway" }
if (-not $Project) {
    $settings = Join-Path $conf "settings.txt"
    if (Test-Path $settings) {
        $line = Get-Content $settings | Where-Object { $_ -like "last_project=*" } | Select-Object -First 1
        if ($line) { $Project = $line.Substring("last_project=".Length).Trim() }
    }
}
if (-not $Project -or -not (Test-Path $Project -PathType Container)) { $Project = $HOME }
$Project = (Resolve-Path $Project).Path
$name = "kernway - " + (Split-Path -Leaf $Project)

# 1. kernway's tools in every Claude Code session (one-time)
& claude mcp get kernway *> $null
if ($LASTEXITCODE -ne 0) {
    Say "Registering kernway's MCP tools with Claude Code (user scope)"
    Run "claude" @("mcp", "add", "--scope", "user", "--transport", "stdio", "kernway", "--", $kernway, "mcp")
}

# 2. kernway itself (reuse a running window)
$running = $null
$endpoint = Join-Path $conf "automation.json"
if (Test-Path $endpoint) {
    try {
        $kpid = (Get-Content $endpoint -Raw | ConvertFrom-Json).pid
        if ($kpid -and (Get-Process -Id $kpid -ErrorAction SilentlyContinue)) { $running = $kpid }
    } catch {}
}
if ($running) {
    Say "kernway is already running (pid $running)"
} else {
    Say "Starting kernway on $Project"
    if ($dry) {
        Write-Host "  $ KERNWAY_NO_REMOTE_CONTROL=1 $kernway $Project"
    } else {
        # Remote Control runs in this window: tell kernway not to start its own.
        $env:KERNWAY_NO_REMOTE_CONTROL = "1"
        Start-Process -FilePath $kernway -ArgumentList "`"$Project`""
        Remove-Item Env:KERNWAY_NO_REMOTE_CONTROL
    }
}

# 3. Claude Code Remote Control, wired to kernway
Set-Location $Project
$flags = @()
if ($env:KERNWAY_CHROME -ne "0") { $flags += "--chrome" }
if ($env:KERNWAY_PERMISSION) { $flags += @("--permission-mode", $env:KERNWAY_PERMISSION) }

Say "Claude Remote Control in $Project - open the Claude app (Code) or claude.ai/code"
$start = Get-Date
Run "claude" (@("remote-control") + $flags + @("--continue"))
# --continue exits at once when no recent session was recorded here: start a new one.
if ($LASTEXITCODE -ne 0 -and ((Get-Date) - $start).TotalSeconds -lt 10) {
    Say "No recent session to continue - starting a new one"
    Run "claude" (@("remote-control") + $flags + @("--name", $name, "--spawn", "same-dir"))
}
Say "Remote Control ended. kernway keeps running."
