# Build kernway for THIS Windows machine, tuned for its CPU.
#
#   powershell -ExecutionPolicy Bypass -File scripts\build.ps1            # optimised for this CPU
#   powershell -ExecutionPolicy Bypass -File scripts\build.ps1 -Portable  # safe baseline, copy to other PCs
#
# Output: dist\kernway.exe  (CRT linked statically: no VC++ Redistributable needed)
param([switch]$Portable)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

# Detect the real OS architecture. A 32-bit/emulated PowerShell reports its own
# architecture in PROCESSOR_ARCHITECTURE and the native one in PROCESSOR_ARCHITEW6432.
$arch = $env:PROCESSOR_ARCHITECTURE
if ($env:PROCESSOR_ARCHITEW6432) { $arch = $env:PROCESSOR_ARCHITEW6432 }
switch ($arch) {
  "ARM64" { $target = "aarch64-pc-windows-msvc"; $base = "generic" }
  "AMD64" { $target = "x86_64-pc-windows-msvc";  $base = "x86-64-v2" }
  default { throw "Unsupported architecture: $arch" }
}
$mode = if ($Portable) { "portable" } else { "native" }
$cpu  = if ($Portable) { $base } else { "native" }

Write-Host "kernway: $target  cpu=$cpu  ($mode)"
rustup target add $target | Out-Null
$env:RUSTFLAGS = "$env:RUSTFLAGS -C target-cpu=$cpu -C target-feature=+crt-static"
# Separate target dir per mode so switching modes doesn't rebuild everything.
$env:CARGO_TARGET_DIR = "target\$mode"
cargo build --release --target $target
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item "target\$mode\$target\release\kernway.exe" dist\kernway.exe -Force
Get-Item dist\kernway.exe | ForEach-Object { "dist\kernway.exe  {0:N1} MB" -f ($_.Length / 1MB) }
