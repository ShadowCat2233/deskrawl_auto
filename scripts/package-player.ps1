#requires -Version 7.0
<#
  Package a local player preview without changing the signed release bundle.
  Build first with cargo build --release --target-dir target/player-build -p deskrawl-app -p deskrawl-executor
#>
param(
    [Parameter(Mandatory)][string]$ThirdPartyLicenses,
    [ValidatePattern('^[A-Za-z0-9][A-Za-z0-9_-]+$')]
    [string]$Name = ('Deskrawl-Player-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$build = Join-Path $root 'target/player-build/release'
$dest = Join-Path $root "dist/$Name"
if ((Test-Path -LiteralPath $dest) -or (Test-Path -LiteralPath "$dest.zip")) {
    throw "Destination already exists: $dest"
}
$exe = Join-Path $build 'deskrawl_auto.exe'
$dll = Join-Path $build 'deskrawl_executor.dll'
$assets = Join-Path $root 'crates/deskrawl-http/web'
foreach ($file in @($exe, $dll, $ThirdPartyLicenses)) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing file: $file" }
}
$binary = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe))
foreach ($file in Get-ChildItem -LiteralPath $assets -Recurse -File) {
    $asset = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file.FullName))
    if (!$binary.Contains($asset)) { throw "Rebuild required: $($file.FullName)" }
}
New-Item -ItemType Directory -Path $dest | Out-Null
Copy-Item -LiteralPath $exe,$dll -Destination $dest
foreach ($file in @('LICENSE-APACHE', 'LICENSE-MIT', 'NOTICE')) {
    Copy-Item -LiteralPath (Join-Path $root $file) -Destination $dest
}
Copy-Item -LiteralPath $ThirdPartyLicenses -Destination (Join-Path $dest 'THIRD_PARTY_LICENSES.md')
Get-Content -Raw -Encoding utf8 -LiteralPath (Join-Path $root 'docs/玩家快速上手.txt') |
    Set-Content -Encoding utf8BOM -LiteralPath (Join-Path $dest '先看这里.txt')
$hash = (Get-FileHash -LiteralPath (Join-Path $dest 'deskrawl_executor.dll')).Hash.ToLowerInvariant()
Set-Content -Encoding ascii -LiteralPath (Join-Path $dest 'deskrawl_executor.dll.sha256') -Value "$hash  deskrawl_executor.dll"
Compress-Archive -LiteralPath $dest -DestinationPath "$dest.zip"
Get-FileHash -LiteralPath "$dest.zip"
