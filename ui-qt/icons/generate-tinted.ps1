# generate-tinted.ps1 - the colour step for ui-qt/icons.
#
# The svgs are stroked with currentColor, which Qt 6.8 paints black (see README.md
# section 5). This script produces the per-colour files the shell can actually use:
#
#     pwsh -File ui-qt/icons/generate-tinted.ps1 -Color "#e9edf4,#8f99ab"
#     -> ui-qt/icons/variants/e9edf4/record.svg  ... (one directory per colour)
#
# -Check lints the directory instead (XML, grid, stroke, fills, manifest parity).
#
# Runs from CMake at configure time over FERROUS_ICON_COLORS (the union of the
# palette icon tokens), so a palette edit regenerates the variants. The output
# (variants/) is generated, not source: it is git-ignored.
#
# ASCII only on purpose: this file is read by plain PowerShell on Windows.

[CmdletBinding()]
param(
    [string[]]$Color,
    [switch]$Check,
    [string]$Root = $PSScriptRoot
)

$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding($false)
$manifestPath = Join-Path $Root 'manifest.json'

if (-not (Test-Path $manifestPath)) { throw "manifest.json not found in $Root" }
$manifest = Get-Content $manifestPath -Raw | ConvertFrom-Json

$files = @(Get-ChildItem -Path $Root -Filter '*.svg' -File | Sort-Object Name)

function Get-SvgName {
    param([string]$Path)
    return [System.IO.Path]::GetFileNameWithoutExtension($Path)
}

function Test-Directory {
    $fail = New-Object System.Collections.Generic.List[string]

    if ($files.Count -ne $manifest.icons.Count) {
        $fail.Add("file count $($files.Count) != manifest count $($manifest.icons.Count)")
    }

    $manifestNames = @($manifest.icons | ForEach-Object { $_.name })
    $fileNames = @($files | ForEach-Object { Get-SvgName $_.FullName })

    foreach ($n in $fileNames) {
        if ($manifestNames -notcontains $n) { $fail.Add("$n.svg has no manifest entry") }
    }
    foreach ($n in $manifestNames) {
        if ($fileNames -notcontains $n) { $fail.Add("manifest entry '$n' has no svg") }
    }
    $dupes = $manifestNames | Group-Object | Where-Object { $_.Count -gt 1 }
    foreach ($d in $dupes) { $fail.Add("manifest has '$($d.Name)' $($d.Count) times") }

    foreach ($f in $files) {
        $n = Get-SvgName $f.FullName
        $raw = Get-Content $f.FullName -Raw

        try { $doc = [xml]$raw } catch { $fail.Add("$n.svg does not parse: $($_.Exception.Message)"); continue }
        $svg = $doc.DocumentElement
        if ($null -eq $svg) { $fail.Add("$n.svg has no root element"); continue }

        if ($svg.LocalName -ne 'svg') { $fail.Add("$n.svg root is <$($svg.LocalName)>, not <svg>") }
        if ($svg.viewBox -ne '0 0 24 24') { $fail.Add("$n.svg viewBox is '$($svg.viewBox)'") }
        if ($svg.fill -ne 'none') { $fail.Add("$n.svg root fill is '$($svg.fill)'") }
        if ($svg.stroke -ne 'currentColor') { $fail.Add("$n.svg root stroke is '$($svg.stroke)'") }
        if ($svg.GetAttribute('stroke-width') -ne '1.7') { $fail.Add("$n.svg stroke-width is '$($svg.GetAttribute('stroke-width'))'") }
        if ($svg.GetAttribute('stroke-linecap') -ne 'round') { $fail.Add("$n.svg stroke-linecap is '$($svg.GetAttribute('stroke-linecap'))'") }
        if ($svg.GetAttribute('stroke-linejoin') -ne 'round') { $fail.Add("$n.svg stroke-linejoin is '$($svg.GetAttribute('stroke-linejoin'))'") }

        # No fill anywhere except "none"; no colour baked into a stroke.
        foreach ($m in [regex]::Matches($raw, 'fill="([^"]*)"')) {
            if ($m.Groups[1].Value -ne 'none') { $fail.Add("$n.svg has fill='$($m.Groups[1].Value)' (only fill=none is allowed)") }
        }
        if ($raw -match 'fill\s*:') { $fail.Add("$n.svg uses a style fill") }
        foreach ($m in [regex]::Matches($raw, 'stroke="([^"]*)"')) {
            if ($m.Groups[1].Value -ne 'currentColor') { $fail.Add("$n.svg has stroke='$($m.Groups[1].Value)' (only currentColor is allowed)") }
        }
        if ($raw -notmatch '<title>') { $fail.Add("$n.svg has no <title>") }
        elseif ($raw -notmatch "<title>$([regex]::Escape($n))</title>") { $fail.Add("$n.svg <title> does not match its file name") }
    }

    if ($fail.Count -eq 0) {
        Write-Host "[icons] check: $($files.Count) svgs, manifest parity, 24 grid, 1.7, round, fill=none, currentColor - OK"
        return 0
    }
    Write-Host "[icons] check: $($fail.Count) problem(s)"
    foreach ($line in $fail) { Write-Host "  - $line" }
    return 1
}

if ($Check) {
    exit (Test-Directory)
}

if (-not $Color -or $Color.Count -eq 0) {
    Write-Host "usage: generate-tinted.ps1 -Color '#e9edf4' [, '#8f99ab' ...]"
    Write-Host "       generate-tinted.ps1 -Check"
    exit 2
}

$lint = Test-Directory
if ($lint -ne 0) { throw "the source set does not lint; fix -Check first" }

# -File passes a list as one string, so accept both "a,b" and an array.
$hexes = @()
$wanted = @()
foreach ($c in $Color) { $wanted += ($c -split ',') }
foreach ($c in $wanted) {
    $t = $c.Trim()
    if ($t -eq '') { continue }
    if ($t -notmatch '^#?([0-9a-fA-F]{6})$') {
        throw "'$c' is not #rrggbb (the variant key is RGB; alpha comes from opacity on the row)"
    }
    $hexes += $Matches[1].ToLowerInvariant()
}
$hexes = @($hexes | Select-Object -Unique)

$total = 0
foreach ($hex in $hexes) {
    $outDir = Join-Path (Join-Path $Root 'variants') $hex
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    foreach ($f in $files) {
        $raw = Get-Content $f.FullName -Raw
        $tinted = $raw -replace 'currentColor', "#$hex"
        [System.IO.File]::WriteAllText((Join-Path $outDir $f.Name), $tinted, $utf8)
        $total++
    }
    Write-Host "[icons] $hex -> variants/$hex ($($files.Count) files)"
}

Write-Host "[icons] wrote $total variant files for $($hexes.Count) colour(s)"
