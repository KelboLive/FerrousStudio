<#
.SYNOPSIS
  Run one phase of the Ferrous Qt Quick docking spike.

.DESCRIPTION
  Sets the Qt runtime on PATH and invokes the spike executable. The build
  directory and Qt prefix are overridable. Results (screenshots + JSON
  reports) are written to qt-dock-spike/shots.

.EXAMPLE
  pwsh -File qt-dock-spike/scripts/run-phase.ps1 run1
  pwsh -File qt-dock-spike/scripts/run-phase.ps1 restore
  pwsh -File qt-dock-spike/scripts/run-phase.ps1 sidebar
  pwsh -File qt-dock-spike/scripts/run-phase.ps1 dpi
#>
param(
    [string]$Phase = "run1",
    [string]$BuildDir = "D:\build\ferrous-dock-spike",
    [string]$QtDir = "D:\Qt\6.8.3\msvc2022_64",
    [string]$KddwQmlImport = "D:\build\kddw"
)

$ErrorActionPreference = "Stop"

$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$shots = Join-Path $repoRoot "qt-dock-spike\shots"
$exe = Join-Path $BuildDir "ferrous-dock-spike.exe"

if (-not (Test-Path $exe)) {
    throw "Spike executable not found: $exe. Build it first (see qt-dock-spike/README.md)."
}

$env:PATH = (Join-Path $QtDir "bin") + ";" + $env:PATH
$env:KDDW_QML_IMPORT = $KddwQmlImport

if ($Phase -eq "dpi") {
    # The machine has one 2560x1440 monitor at 100%. Force 150% to exercise
    # floating-window DPR handling. Remove this to test at native scale.
    $env:QT_SCALE_FACTOR = "1.5"
} else {
    Remove-Item Env:QT_SCALE_FACTOR -ErrorAction SilentlyContinue
}

& $exe `
    --phase $Phase `
    --shots $shots `
    --layout (Join-Path $shots "ferrous-layout.json") `
    --bad-layout (Join-Path $shots "ferrous-layout-bad.json")

exit $LASTEXITCODE
