# Drive dist\kernway.exe the way a person does and record, after each step,
# whether Windows still sees the main window responding (the "Not Responding"
# title) and a screenshot. Used by .github/workflows/windows-probe.yml; also
# runs on any Windows machine:  powershell -File scripts\windows-probe.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
Add-Type -AssemblyName System.Drawing, System.Windows.Forms

$out = "target\probe"
Remove-Item -Recurse -Force $out -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $out | Out-Null
$exe = (Resolve-Path dist\kernway.exe).Path

# A small project to open: a few files to search.
$proj = Join-Path $env:RUNNER_TEMP "probe-project"
if (-not $env:RUNNER_TEMP) { $proj = Join-Path $env:TEMP "probe-project" }
New-Item -ItemType Directory -Force "$proj\src" | Out-Null
Set-Content "$proj\src\Main.java" "class Main { public static void main(String[] a) { System.out.println(`"hello`"); } }"
Set-Content "$proj\README.md" "# probe`nhello world"

function Shot($name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$out\$name.png")
  $g.Dispose(); $bmp.Dispose()
}

$results = @()
function Check($step) {
  Start-Sleep -Seconds 8
  $p = Get-Process -Id $script:app.Id -ErrorAction SilentlyContinue
  $state = if (-not $p) { "EXITED" } elseif ($p.Responding) { "responding" } else { "NOT RESPONDING" }
  $titles = (Get-Process -Id $script:app.Id -ErrorAction SilentlyContinue).MainWindowTitle
  Shot ($step -replace '[^A-Za-z0-9]+', '-')
  $line = "{0,-34} {1,-15} main window title: {2}" -f $step, $state, $titles
  Write-Host $line
  $script:results += $line
}

# One MCP tool call through `kernway mcp` (stdio JSON-RPC), at most $timeout s.
function Mcp($tool, $argsJson = "{}", $timeout = 30) {
  $init = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}'
  $call = '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"' + $tool + '","arguments":' + $argsJson + '}}'
  $in = (Resolve-Path $out).Path + "\mcp-$tool.in"
  Set-Content -Path $in -Value ($init, $call) -Encoding ascii
  $p = Start-Process $exe -ArgumentList "mcp" -RedirectStandardInput $in -RedirectStandardOutput "$out\mcp-$tool.out" -RedirectStandardError "$out\mcp-$tool.err" -NoNewWindow -PassThru
  if ($p.WaitForExit($timeout * 1000)) {
    $r = ((Get-Content "$out\mcp-$tool.out" -Raw) + " " + (Get-Content "$out\mcp-$tool.err" -Raw)).Trim()
  } else { Stop-Process -Id $p.Id -Force; $r = "TIMEOUT after $timeout s" }
  $short = if ($r.Length -gt 300) { $r.Substring(0, 300) + "…" } else { $r }
  Write-Host "mcp $tool -> $short"
  $script:results += "mcp $tool -> $short"
}

$ws = New-Object -ComObject WScript.Shell
function Keys($keys) {
  [void]$ws.AppActivate($script:app.Id)
  Start-Sleep -Milliseconds 500
  $ws.SendKeys($keys)
}

$script:app = Start-Process $exe -ArgumentList "`"$proj`"" -PassThru
Start-Sleep -Seconds 20
Check "started"
Mcp "app_state"

Mcp "code_index_dialog"
Check "code index dialog (MCP)"
Keys "{ESC}"
Check "code index dialog closed (Esc)"

Keys "^+f"
Check "find in files (Ctrl+Shift+F)"
Keys "hello"
Check "find in files typed"
Keys "{ESC}"
Check "find in files closed (Esc)"

# Two Shift taps alone (SendKeys cannot press a bare Shift).
Add-Type -Namespace Probe -Name Kb -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, System.UIntPtr extra);'
[void]$ws.AppActivate($script:app.Id); Start-Sleep -Milliseconds 500
foreach ($i in 1..2) {
  [Probe.Kb]::keybd_event(0x10, 0, 0, [System.UIntPtr]::Zero); Start-Sleep -Milliseconds 60
  [Probe.Kb]::keybd_event(0x10, 0, 2, [System.UIntPtr]::Zero); Start-Sleep -Milliseconds 120
}
Check "search everywhere (Shift Shift)"
Keys "{ESC}"
Check "search everywhere closed"

Mcp "app_state"
$results | Set-Content "$out\results.txt"
Stop-Process -Id $script:app.Id -Force -ErrorAction SilentlyContinue
if ($results -match "NOT RESPONDING|EXITED|TIMEOUT") { Write-Host "::error::kernway stopped responding (see results.txt and the screenshots)"; exit 1 }
