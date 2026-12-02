# Package dist\kernway.exe as an MSIX for the Microsoft Store.
#
#   $env:MSIX_IDENTITY_NAME            = "<Package/Identity/Name>"
#   $env:MSIX_PUBLISHER                = "CN=…"   (Package/Identity/Publisher)
#   $env:MSIX_PUBLISHER_DISPLAY_NAME   = "<Package/Properties/PublisherDisplayName>"
#   powershell -ExecutionPolicy Bypass -File packaging\msix\build-msix.ps1
#
# The values come from Partner Center (the product ▸ Product management ▸
# Product identity); they are not secret. Output: dist\kernway-studio.msix,
# unsigned — the Store signs it when it publishes it. The version is
# Cargo.toml's (x.y.z → x.y.z.0: the Store wants the fourth part 0).
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..\..")

foreach ($v in "MSIX_IDENTITY_NAME", "MSIX_PUBLISHER", "MSIX_PUBLISHER_DISPLAY_NAME") {
  if (-not (Get-Item "env:$v" -ErrorAction SilentlyContinue).Value) { throw "$v is not set (Partner Center ▸ Product identity)" }
}
if (-not (Test-Path dist\kernway.exe)) { throw "dist\kernway.exe is missing: build it first (scripts\build.ps1 -Portable)" }

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value + ".0"
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }

# The package's folder: the program, its logos, the manifest with the values in.
$stage = "target\msix"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$stage\Assets" | Out-Null
Copy-Item dist\kernway.exe $stage
Copy-Item packaging\msix\Assets\*.png "$stage\Assets"
$xml = Get-Content packaging\msix\AppxManifest.xml -Raw
$xml = $xml.Replace('${IDENTITY_NAME}', $env:MSIX_IDENTITY_NAME).Replace('${PUBLISHER}', $env:MSIX_PUBLISHER).Replace('${PUBLISHER_DISPLAY_NAME}', [Security.SecurityElement]::Escape($env:MSIX_PUBLISHER_DISPLAY_NAME)).Replace('${VERSION}', $version).Replace('${ARCH}', $arch)
Set-Content -Path "$stage\AppxManifest.xml" -Value $xml -Encoding UTF8

# makeappx comes with the Windows SDK (installed on GitHub's Windows runners).
$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" | Sort-Object FullName -Descending | Select-Object -First 1
if (-not $makeappx) { throw "makeappx.exe not found: install the Windows SDK" }
& $makeappx.FullName pack /o /d $stage /p dist\kernway-studio.msix
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Get-Item dist\kernway-studio.msix | ForEach-Object { "dist\kernway-studio.msix  $version  {0:N1} MB" -f ($_.Length / 1MB) }
