# Regenerates the evidence runs. Each run is self-contained (screenshots +
# run.log). Close other apps if you need clean screen captures; the primary
# PNGs use PrintWindow, so overlapping windows are normally excluded anyway.
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$exe = Join-Path $root 'build\ferrous-webview-spike.exe'
if (-not (Test-Path $exe)) { throw "Build first: $exe not found" }

$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"

Write-Host '--- main evidence (DPR 1.0, dark default background) ---'
& $exe --phase auto --shots (Join-Path $root 'shots') --bg dark
if ($LASTEXITCODE -ne 0) { throw "main run failed: $LASTEXITCODE" }

# 4x close-up of the clipped dock corner (dock at scene 916,88 at this size).
Add-Type -AssemblyName System.Drawing
$mainShot = Join-Path $root 'shots\01-dock-page.png'
if (Test-Path $mainShot) {
    $src = [System.Drawing.Image]::FromFile($mainShot)
    $crop = New-Object System.Drawing.Bitmap 160, 150
    $gc = [System.Drawing.Graphics]::FromImage($crop)
    $gc.DrawImage($src,
        (New-Object System.Drawing.Rectangle 0, 0, 160, 150),
        (New-Object System.Drawing.Rectangle 890, 70, 160, 150),
        [System.Drawing.GraphicsUnit]::Pixel)
    $big = New-Object System.Drawing.Bitmap 640, 600
    $gb = [System.Drawing.Graphics]::FromImage($big)
    $gb.InterpolationMode = 'NearestNeighbor'
    $gb.PixelOffsetMode = 'Half'
    $gb.DrawImage($crop, 0, 0, 640, 600)
    $big.Save((Join-Path $root 'shots\corner-closeup.png'))
    $gb.Dispose(); $big.Dispose(); $gc.Dispose(); $crop.Dispose(); $src.Dispose()
}

Write-Host '--- DPR 1.25 ---'
Remove-Item -Recurse -Force (Join-Path $root 'shots\dpi125') -ErrorAction SilentlyContinue
$env:QT_SCALE_FACTOR = '1.25'
& $exe --phase auto --shots (Join-Path $root 'shots\dpi125') --bg dark
$dpiExit = $LASTEXITCODE
Remove-Item Env:QT_SCALE_FACTOR
if ($dpiExit -ne 0) { throw "dpi run failed: $dpiExit" }

Write-Host '--- flash comparison: default white background ---'
Remove-Item -Recurse -Force (Join-Path $root 'shots\experiments\default-white') -ErrorAction SilentlyContinue
& $exe --phase auto --shots (Join-Path $root 'shots\experiments\default-white') --bg default
if ($LASTEXITCODE -ne 0) { throw "white-background run failed: $LASTEXITCODE" }

Write-Host '--- flash mitigation: hide until ready ---'
Remove-Item -Recurse -Force (Join-Path $root 'shots\experiments\hide-until-ready') -ErrorAction SilentlyContinue
& $exe --phase auto --shots (Join-Path $root 'shots\experiments\hide-until-ready') --bg dark --hide-until-ready
if ($LASTEXITCODE -ne 0) { throw "hide-until-ready run failed: $LASTEXITCODE" }

# Keep the comparison runs small: logs and flash frames only.
foreach ($exp in @('default-white', 'hide-until-ready')) {
    $dir = Join-Path $root "shots\experiments\$exp"
    Get-ChildItem $dir -Filter '*.png' -File -ErrorAction SilentlyContinue |
        Where-Object { $_.DirectoryName -eq $dir } | Remove-Item -Force
}

# Convenience copies at the top level for the README table.
Copy-Item (Join-Path $root 'shots\dpi125\01-dock-page.png') `
    (Join-Path $root 'shots\08-dpi125-dock-page.png') -Force
Copy-Item (Join-Path $root 'shots\dpi125\02-overlap-popup.png') `
    (Join-Path $root 'shots\09-dpi125-overlap-popup.png') -Force
Copy-Item (Join-Path $root 'shots\experiments\default-white\flash\peak-white.png') `
    (Join-Path $root 'shots\10-white-flash-peak.png') -Force
Copy-Item (Join-Path $root 'shots\experiments\hide-until-ready\flash\first-frame.png') `
    (Join-Path $root 'shots\11-hide-until-ready-first-frame.png') -Force

Write-Host 'Done. Evidence under shots\.'
