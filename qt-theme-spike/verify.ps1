# Theme parity check for the Qt spike.
#
# 1. Dumps the resolved Theme singleton tokens for each shell and compares the
#    core palette/geometry values with the constants in app/src/theme.rs.
# 2. Re-opens the three 1440x860 screenshots and checks the canvas size and the
#    backdrop pixel at (4, 800), which is outside all three Glass blobs and all
#    panels, so it must be the exact bg colour in every shell.
#
# Usage (from qt-theme-spike, with Qt's bin on PATH or at the default location):
#   pwsh -File verify.ps1

param(
    [string]$Exe = (Join-Path $PSScriptRoot 'build\ferrous_theme_spike.exe'),
    [string]$TokenDir = (Join-Path $PSScriptRoot 'tokens'),
    [string]$ShotDir = (Join-Path $PSScriptRoot 'shots')
)

$ErrorActionPreference = 'Stop'

$qtBin = 'D:\Qt\6.8.3\msvc2022_64\bin'
if (Test-Path $qtBin) { $env:PATH = "$qtBin;$env:PATH" }
$env:QT_FORCE_STDERR_LOGGING = '1'

if (-not (Test-Path $Exe)) { throw "missing executable: $Exe" }
New-Item -ItemType Directory -Force -Path $TokenDir | Out-Null

$expected = @{
    graphite = @{
        colors = @{
            bg          = @(8, 9, 12, 255)
            panel       = @(16, 19, 24, 255)
            surface     = @(25, 30, 38, 255)
            border      = @(36, 43, 54, 255)
            text        = @(233, 237, 244, 255)
            muted       = @(139, 149, 167, 255)
            faint       = @(93, 104, 121, 255)
            accent      = @(106, 167, 255, 255)
            accent2     = @(167, 139, 250, 255)
            onAccentInk = @(7, 16, 31, 255)
            lineSoft    = @(22, 26, 32, 255)
            chrome      = @(8, 9, 12, 255)
            panelFill   = @(16, 19, 24, 255)
            hoverSurface   = @(43, 48, 55, 255)
            pressedSurface = @(57, 62, 68, 255)
            hoverBorder    = @(54, 58, 64, 255)
        }
        nums = @{ radius = 12; radiusSm = 8; tabHeight = 34; pad = 12; gap = 8 }
        flags = @{ uppercaseHeaders = $false; glassy = $false; fullGlass = $false }
        blobs = @()
    }
    glass = @{
        colors = @{
            bg          = @(5, 3, 12, 255)
            panel       = @(23, 17, 42, 255)
            surface     = @(36, 29, 66, 255)
            border      = @(185, 167, 255, 43)
            text        = @(241, 236, 255, 255)
            muted       = @(180, 167, 209, 255)
            faint       = @(139, 122, 169, 255)
            accent      = @(192, 132, 252, 255)
            accent2     = @(94, 234, 212, 255)
            onAccentInk = @(23, 10, 43, 255)
            lineSoft    = @(185, 167, 255, 43)
            chrome      = @(255, 255, 255, 7)
            panelFill   = @(255, 255, 255, 10)
            hoverSurface   = @(54, 47, 81, 255)
            pressedSurface = @(67, 61, 92, 255)
            hoverBorder    = @(219, 210, 255, 73)
        }
        nums = @{ radius = 16; radiusSm = 11; tabHeight = 36; pad = 9; gap = 9 }
        flags = @{ uppercaseHeaders = $false; glassy = $true; fullGlass = $true }
        blobs = @(
            @{ x = 0.10; y = -0.05; radius = 0.50; color = @(139, 92, 246, 255); alpha = 77 },
            @{ x = 0.95; y = 0.05; radius = 0.42; color = @(45, 212, 191, 255); alpha = 41 },
            @{ x = 0.70; y = 1.10; radius = 0.56; color = @(236, 72, 153, 255); alpha = 36 }
        )
    }
    broadcast = @{
        colors = @{
            bg          = @(10, 10, 11, 255)
            panel       = @(20, 20, 22, 255)
            surface     = @(30, 30, 34, 255)
            border      = @(45, 45, 52, 255)
            text        = @(255, 255, 255, 255)
            muted       = @(156, 156, 166, 255)
            faint       = @(106, 106, 116, 255)
            accent      = @(255, 59, 48, 255)
            accent2     = @(255, 138, 61, 255)
            onAccentInk = @(255, 255, 255, 255)
            lineSoft    = @(27, 27, 31, 255)
            chrome      = @(10, 10, 11, 255)
            panelFill   = @(20, 20, 22, 255)
            hoverSurface   = @(48, 48, 52, 255)
            pressedSurface = @(62, 62, 65, 255)
            hoverBorder    = @(59, 59, 63, 255)
        }
        nums = @{ radius = 6; radiusSm = 4; tabHeight = 34; pad = 10; gap = 8 }
        flags = @{ uppercaseHeaders = $true; glassy = $false; fullGlass = $false }
        blobs = @()
    }
}

$failures = [System.Collections.Generic.List[string]]::new()
$checks = 0

function Check($condition, [string]$message) {
    $script:checks++
    if (-not $condition) { $script:failures.Add($message) }
}

foreach ($theme in $expected.Keys | Sort-Object) {
    $jsonPath = Join-Path $TokenDir "$theme.json"
    & $Exe --theme $theme --dump-tokens $jsonPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "token dump failed for $theme" }
    $data = Get-Content -Raw -LiteralPath $jsonPath | ConvertFrom-Json
    $want = $expected[$theme]

    foreach ($token in $want.colors.Keys) {
        $c = $data.$token
        $actual = @($c.r, $c.g, $c.b, $c.a)
        $expectedText = ($want.colors[$token] -join ',')
        $actualText = ($actual -join ',')
        Check ($actualText -eq $expectedText) "$theme.$token expected $expectedText, got $actualText"
    }

    foreach ($num in $want.nums.Keys) {
        $actual = [double]$data.$num
        $expectedValue = [double]$want.nums[$num]
        Check ([math]::Abs($actual - $expectedValue) -lt 1e-9) `
            "$theme.$num expected $expectedValue, got $actual"
    }

    foreach ($flag in $want.flags.Keys) {
        Check ([bool]$data.$flag -eq [bool]$want.flags[$flag]) `
            "$theme.$flag expected $($want.flags[$flag]), got $($data.$flag)"
    }

    Check (@($data.blobs).Count -eq @($want.blobs).Count) `
        "$theme blob count expected $(@($want.blobs).Count), got $(@($data.blobs).Count)"
    for ($i = 0; $i -lt [math]::Min(@($data.blobs).Count, @($want.blobs).Count); $i++) {
        $b = $data.blobs[$i]
        $w = $want.blobs[$i]
        Check ([math]::Abs($b.x - $w.x) -lt 1e-9) "$theme.blob[$i].x expected $($w.x), got $($b.x)"
        Check ([math]::Abs($b.y - $w.y) -lt 1e-9) "$theme.blob[$i].y expected $($w.y), got $($b.y)"
        Check ([math]::Abs($b.radius - $w.radius) -lt 1e-9) `
            "$theme.blob[$i].radius expected $($w.radius), got $($b.radius)"
        Check ($b.alpha -eq $w.alpha) "$theme.blob[$i].alpha expected $($w.alpha), got $($b.alpha)"
        $actual = @($b.color.r, $b.color.g, $b.color.b, $b.color.a) -join ','
        $expectedText = $w.color -join ','
        Check ($actual -eq $expectedText) "$theme.blob[$i].color expected $expectedText, got $actual"
    }
}

Add-Type -AssemblyName System.Drawing
foreach ($theme in $expected.Keys | Sort-Object) {
    $shot = Join-Path $ShotDir "$theme.png"
    Check (Test-Path $shot) "missing screenshot $shot"
    if (-not (Test-Path $shot)) { continue }
    $bmp = [System.Drawing.Bitmap]::FromFile($shot)
    try {
        Check ($bmp.Width -eq 1440 -and $bmp.Height -eq 860) `
            "$theme screenshot expected 1440x860, got $($bmp.Width)x$($bmp.Height)"
        $bg = $expected[$theme].colors['bg']
        $p = $bmp.GetPixel(4, 800)
        $actual = @($p.R, $p.G, $p.B, $p.A) -join ','
        $expectedText = $bg -join ','
        Check ($actual -eq $expectedText) `
            "$theme backdrop pixel (4,800) expected $expectedText, got $actual"
    } finally {
        $bmp.Dispose()
    }
}

if ($failures.Count -gt 0) {
    Write-Host "FAIL: $($failures.Count) of $checks checks failed" -ForegroundColor Red
    $failures | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    exit 1
}

Write-Host "PASS: $checks checks — palette, geometry, blobs, screenshot size and backdrop pixel" -ForegroundColor Green
