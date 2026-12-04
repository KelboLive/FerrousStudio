#requires -Version 7.0
<#
.SYNOPSIS
    Conservative disk cleanup for this dev machine: Ferrous/cargo build output,
    crash dumps and stale package trees.

.DESCRIPTION
    Validation runs leave several GB of scratch under %TEMP%, and cargo test
    profiles under target\, on a machine whose C: is small. This removes only
    paths Ferrous or cargo owns. It is a dry run by default: every candidate is
    listed with its size and the reason it is safe, and nothing is deleted until
    -Apply is passed. -Apply -WhatIf prints the same list without deleting.

    Categories, in order:

      1  target\debug, target\ci-test           cargo dev/test profiles
                                                (target\release only with -IncludeRelease)
      2  %LOCALAPPDATA%\CrashDumps\*.dmp *.txt  WER crash dumps, ours and others'
      3  target\qt-package-* but the newest     stale package trees
      4  %TEMP%\ferrous-*, %TEMP%\opencode-*    only with -OlderThanDays (default 1)
      5  WER ReportArchive/ReportQueue folders  Windows-managed, also -OlderThanDays
      6  cargo registry *.crate tarballs        only with -CargoRegistryCache

    Age rule: an item counts as old only when nothing in it was written after the
    cutoff, so a directory with a fresh log inside is held back even if its own
    timestamp is old.

    Refuses to touch release\, dist\, dist-redist\, crates\, ui-qt\, docs\,
    installer\, or any other path in the repository outside target\; refuses
    drive roots, %TEMP% itself and the user profile; skips reparse points; never
    matches another application's %TEMP% entries. Refuses to run while cargo,
    rustc, ferrous_qt or ninja is running unless -Force.

    Prints free space before and after. Exit 0 when there is nothing to do (or
    everything requested was removed); exit 1 only on a real error. Items that
    are in use are reported as skipped, not as errors.

.PARAMETER Apply
    Delete the candidates. Without it the script only reports.

.PARAMETER IncludeRelease
    Also offer target\release. Off by default: it is the build used for
    packaging, benchmarks and the packaged shell.

.PARAMETER OlderThanDays
    Age cutoff for categories 2, 4 and 5. Default 1. Use 0 to accept everything
    written before now.

.PARAMETER CargoRegistryCache
    Also offer the .crate tarballs in the cargo registry cache (re-downloadable).
    Off by default.

.PARAMETER Force
    Run even while a build or the Qt shell is running. Does not change the
    safety rules above; files still in use are skipped.

.PARAMETER CrashDumpDir
    Override the CrashDumps location. Default %LOCALAPPDATA%\CrashDumps.

.PARAMETER CargoRegistryCacheDir
    Override the cargo registry cache. Default D:\Rust\cargo\registry\cache, then
    %CARGO_HOME%\registry\cache, then %USERPROFILE%\.cargo\registry\cache.

.EXAMPLE
    pwsh -File tools/clean.ps1

    Dry run: list candidates, sizes and reasons. Nothing is deleted.

.EXAMPLE
    pwsh -File tools/clean.ps1 -Apply

    Remove the default candidates.

.EXAMPLE
    pwsh -File tools/clean.ps1 -Apply -OlderThanDays 0 -CargoRegistryCache

    A full sweep: every Ferrous temp item, plus the registry cache.

.NOTES
    Measured 2026-12-04 on the dev PC: %TEMP% held ~3.1 GB of ferrous-* scratch
    (five 300 MB ferrous-update-stream-* dirs, seven 64 MB ferrous-migrate-bounds-*,
    one 74 MB ferrous-nv12-scale) while C: was down to 21 GB free.
#>
[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'Medium')]
param(
    [switch]$Apply,
    [switch]$IncludeRelease,
    [ValidateRange(0, 3650)][double]$OlderThanDays = 1,
    [switch]$CargoRegistryCache,
    [switch]$Force,
    [string]$CrashDumpDir,
    [string]$CargoRegistryCacheDir
)

$ErrorActionPreference = 'Stop'

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$TargetRoot = Join-Path $RepoRoot 'target'
$Sep = [IO.Path]::DirectorySeparatorChar

# Repository trees a cleanup must never touch, even by accident.
$ProtectedNames = @(
    'release', 'dist', 'dist-redist', 'crates', 'ui-qt', 'docs', 'installer',
    'app', 'plugins', 'vendor', 'tools', 'assets', 'winget', 'fuzz', '.git'
)
# Whole trees that are never a candidate, and directories whose contents may be
# touched (CrashDumps is under LOCALAPPDATA) but which may not be removed.
$ProtectedTrees = @(
    $env:WINDIR,
    $env:APPDATA,
    $env:ProgramFiles,
    ${env:ProgramFiles(x86)},
    $env:ProgramData
) | Where-Object { $_ } | ForEach-Object { ([IO.Path]::GetFullPath($_)).TrimEnd($Sep) }

$ProtectedExact = @(
    $RepoRoot,
    $TargetRoot,
    $env:USERPROFILE,
    $env:LOCALAPPDATA,
    $env:TEMP
) | Where-Object { $_ } | ForEach-Object { ([IO.Path]::GetFullPath($_)).TrimEnd($Sep) }

$Cutoff = (Get-Date).AddDays(-$OlderThanDays)
$Now = Get-Date

$script:Candidates = [System.Collections.Generic.List[object]]::new()
$script:Failures = 0
$script:Skipped = 0
$script:Held = 0

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

function Format-Size {
    param([double]$Bytes)
    if ($Bytes -ge 1GB) { return '{0:N2} GB' -f ($Bytes / 1GB) }
    if ($Bytes -ge 1MB) { return '{0:N1} MB' -f ($Bytes / 1MB) }
    if ($Bytes -ge 1KB) { return '{0:N0} KB' -f ($Bytes / 1KB) }
    return "$([int]$Bytes) B"
}

function Format-Age {
    param([datetime]$When)
    $span = $Now - $When
    if ($span.TotalDays -ge 2) { return '{0:N1} d' -f $span.TotalDays }
    if ($span.TotalHours -ge 1) { return '{0:N1} h' -f $span.TotalHours }
    return '{0:N0} min' -f [math]::Max(0, $span.TotalMinutes)
}

function Write-Section {
    param([string]$Title)
    Write-Host ''
    Write-Host "== $Title" -ForegroundColor Cyan
}

# Size and newest write time in one walk, so a directory that gained a file
# since its own timestamp was set is not treated as idle.
function Get-TreeStats {
    param([Parameter(Mandatory)][string]$LiteralPath)
    $item = Get-Item -LiteralPath $LiteralPath -Force -ErrorAction Stop
    if (-not $item.PSIsContainer) {
        return [pscustomobject]@{ Bytes = [double]$item.Length; Newest = $item.LastWriteTime }
    }
    $bytes = [double]0
    $newest = $item.LastWriteTime
    foreach ($entry in (Get-ChildItem -LiteralPath $LiteralPath -Recurse -File -Force -ErrorAction SilentlyContinue)) {
        $bytes += $entry.Length
        if ($entry.LastWriteTime -gt $newest) { $newest = $entry.LastWriteTime }
    }
    return [pscustomobject]@{ Bytes = $bytes; Newest = $newest }
}

# A short, explicit allow-list. Returns $null when the path may be removed,
# otherwise the reason it must not be.
function Test-SafeTarget {
    param([Parameter(Mandatory)][string]$LiteralPath)

    $full = [IO.Path]::GetFullPath($LiteralPath).TrimEnd($Sep)
    if (-not (Test-Path -LiteralPath $full)) { return 'path does not exist' }

    $root = [IO.Path]::GetPathRoot($full).TrimEnd($Sep)
    if ($full -eq $root) { return 'refusing to remove a drive root' }

    foreach ($protected in $ProtectedExact) {
        if ($full.Equals($protected, [StringComparison]::OrdinalIgnoreCase)) {
            return "refusing to remove '$protected' itself"
        }
    }
    foreach ($protected in $ProtectedTrees) {
        if ($full.Equals($protected, [StringComparison]::OrdinalIgnoreCase) -or
            $full.StartsWith($protected + $Sep, [StringComparison]::OrdinalIgnoreCase)) {
            return "refusing to touch '$protected'"
        }
    }

    if ($full.StartsWith($RepoRoot + $Sep, [StringComparison]::OrdinalIgnoreCase)) {
        if (-not $full.StartsWith($TargetRoot + $Sep, [StringComparison]::OrdinalIgnoreCase)) {
            return 'refusing to touch a repository path outside target\'
        }
        if ($full -eq $TargetRoot) { return 'refusing to remove target\ itself' }
        $releaseRoot = Join-Path $TargetRoot 'release'
        if (-not $IncludeRelease -and
            ($full.Equals($releaseRoot, [StringComparison]::OrdinalIgnoreCase) -or
             $full.StartsWith($releaseRoot + $Sep, [StringComparison]::OrdinalIgnoreCase))) {
            return 'refusing target\release without -IncludeRelease'
        }
    }

    if ($ProtectedNames -contains (Split-Path -Leaf $full)) {
        return "refusing a path named '$([IO.Path]::GetFileName($full))'"
    }

    if ((Get-Item -LiteralPath $full -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        return 'reparse point (junction/symlink); not followed'
    }

    return $null
}

function Add-Candidate {
    param(
        [Parameter(Mandatory)][string]$Category,
        [Parameter(Mandatory)][string]$Label,
        [Parameter(Mandatory)][double]$Bytes,
        [Parameter(Mandatory)][string]$Reason,
        [Parameter(Mandatory)][string[]]$Items
    )
    $script:Candidates.Add([pscustomobject]@{
        Category = $Category
        Label    = $Label
        Bytes    = $Bytes
        Reason   = $Reason
        Items    = $Items
    })
}

function Add-PathCandidate {
    param(
        [Parameter(Mandatory)][string]$Category,
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Reason,
        [switch]$NoAgeFilter
    )

    $refusal = Test-SafeTarget -LiteralPath $Path
    if ($refusal) {
        Write-Host ("  skipped  {0}  ({1})" -f $Path, $refusal) -ForegroundColor DarkYellow
        $script:Skipped++
        return
    }

    $stats = Get-TreeStats -LiteralPath $Path
    if (-not $NoAgeFilter -and $stats.Newest -ge $Cutoff) {
        Write-Host ("  held     {0}  (written {1} ago; -OlderThanDays {2})" -f
            $Path, (Format-Age $stats.Newest), $OlderThanDays) -ForegroundColor DarkGray
        $script:Held++
        return
    }

    Add-Candidate -Category $Category -Label $Path -Bytes $stats.Bytes `
        -Reason ("{0}; last write {1}" -f $Reason, $stats.Newest.ToString('yyyy-MM-dd HH:mm')) `
        -Items @($Path)
}

# ---------------------------------------------------------------------------
# Pre-flight
# ---------------------------------------------------------------------------

$busy = @(Get-Process -Name 'cargo', 'rustc', 'ferrous_qt', 'ninja' -ErrorAction SilentlyContinue)
if ($busy.Count -gt 0 -and -not $Force) {
    $names = ($busy | ForEach-Object { "$($_.ProcessName)($($_.Id))" } | Sort-Object -Unique) -join ', '
    Write-Host "Refusing to clean while a build or the Qt shell is running: $names" -ForegroundColor Red
    Write-Host 'Stop it, or pass -Force (files in use are skipped anyway).'
    exit 1
}

if (-not (Test-Path -LiteralPath $TargetRoot)) {
    Write-Host "No target\ directory at $TargetRoot; nothing cargo-owned to clean." -ForegroundColor DarkGray
}

$CrashDumpDir = if ($CrashDumpDir) {
    [IO.Path]::GetFullPath($CrashDumpDir)
} else {
    Join-Path $env:LOCALAPPDATA 'CrashDumps'
}

if (-not $CargoRegistryCacheDir) {
    $cacheCandidates = @(
        'D:\Rust\cargo\registry\cache',
        (Join-Path $env:CARGO_HOME 'registry\cache'),
        (Join-Path $env:USERPROFILE '.cargo\registry\cache')
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }
    $CargoRegistryCacheDir = $cacheCandidates | Select-Object -First 1
} else {
    $CargoRegistryCacheDir = [IO.Path]::GetFullPath($CargoRegistryCacheDir)
}

# Free space is snapshotted for every drive the script may touch (plus the repo
# and %TEMP% drive), so the before/after line is always meaningful.
$script:Drives = @(
    [IO.Path]::GetPathRoot($RepoRoot),
    [IO.Path]::GetPathRoot($env:TEMP),
    [IO.Path]::GetPathRoot($CrashDumpDir)
) | Where-Object { $_ } | Sort-Object -Unique

function Get-FreeSpace {
    param([Parameter(Mandatory)][string]$Root)
    try {
        return ([IO.DriveInfo]::new($Root)).AvailableFreeSpace
    } catch {
        return $null
    }
}

$freeBefore = @{}
foreach ($drive in $script:Drives) { $freeBefore[$drive] = Get-FreeSpace -Root $drive }

function Write-FreeSpace {
    param([hashtable]$Snapshot)
    (($Snapshot.Keys | Sort-Object | ForEach-Object {
        $value = $Snapshot[$_]
        if ($null -eq $value) { "$($_ -replace '\\$', '') unknown" }
        else { "$($_ -replace '\\$', '') {0:N2} GB free" -f ($value / 1GB) }
    }) -join ' | ')
}

# ---------------------------------------------------------------------------
# Collect candidates
# ---------------------------------------------------------------------------

$mode = if ($Apply) { 'APPLY' } else { 'DRY RUN (nothing is deleted; add -Apply)' }
Write-Host ''
Write-Host "Ferrous Studio cleanup - $mode" -ForegroundColor Green
Write-Host "Repo       $RepoRoot"
Write-Host "Temp       $env:TEMP"
Write-Host "Age cutoff $($Cutoff.ToString('yyyy-MM-dd HH:mm')) (-OlderThanDays $OlderThanDays)"
Write-Host ("Free space before: " + (Write-FreeSpace -Snapshot $freeBefore))

# 1. Cargo dev/test profiles.
Write-Section 'Cargo dev/test profiles (target\)'
$profiles = @('debug', 'ci-test')
if ($IncludeRelease) { $profiles += 'release' }
foreach ($name in $profiles) {
    $path = Join-Path $TargetRoot $name
    if (-not (Test-Path -LiteralPath $path)) {
        Write-Host ("  absent   {0}" -f $path) -ForegroundColor DarkGray
        continue
    }
    Add-PathCandidate -Category 'cargo profile' -Path $path -NoAgeFilter `
        -Reason "cargo $name profile; rebuilt by the next cargo build/test"
}

# 2. WER crash dumps.
Write-Section "Crash dumps ($CrashDumpDir)"
if (-not (Test-Path -LiteralPath $CrashDumpDir)) {
    Write-Host '  absent   no CrashDumps directory' -ForegroundColor DarkGray
} else {
    $dumps = @(Get-ChildItem -LiteralPath $CrashDumpDir -File -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Extension -in '.dmp', '.txt' })
    if ($dumps.Count -eq 0) {
        Write-Host '  none' -ForegroundColor DarkGray
    } else {
        Write-Host ("  {0} file(s), {1}" -f $dumps.Count, (Format-Size ($dumps | Measure-Object Length -Sum).Sum)) -ForegroundColor DarkGray
    }
    foreach ($dump in $dumps) {
        Add-PathCandidate -Category 'crash dump' -Path $dump.FullName `
            -Reason 'Windows Error Reporting dump; safe to delete'
    }
}

# 3. Stale Qt package trees, newest kept.
Write-Section 'Qt package trees (target\qt-package*)'
$packages = @()
if (Test-Path -LiteralPath $TargetRoot) {
    $packages = @(Get-ChildItem -LiteralPath $TargetRoot -Directory -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq 'qt-package' -or $_.Name -like 'qt-package-*' } |
        Sort-Object LastWriteTime -Descending)
}
if ($packages.Count -eq 0) {
    Write-Host '  none' -ForegroundColor DarkGray
} else {
    Write-Host ("  keeping newest  {0}" -f $packages[0].FullName) -ForegroundColor DarkGray
    foreach ($stale in ($packages | Select-Object -Skip 1)) {
        Add-PathCandidate -Category 'stale package' -Path $stale.FullName -NoAgeFilter `
            -Reason ("older package tree; newest kept ({0})" -f $packages[0].Name)
    }
    if ($packages.Count -eq 1) { Write-Host '  no stale trees' -ForegroundColor DarkGray }
}

# 4. Our own %TEMP% entries only.
Write-Section "Own scratch in TEMP (ferrous-*, opencode-*)"
$tempItems = @(Get-ChildItem -LiteralPath $env:TEMP -Force -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -like 'ferrous-*' -or $_.Name -like 'opencode-*' })
$tempCandidates = @()
foreach ($item in $tempItems) {
    # Cheap pre-filter; the authoritative check is the full walk below.
    if ($item.LastWriteTime -ge $Cutoff) { $script:Held++; continue }
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        Write-Host ("  skipped  {0}  (reparse point)" -f $item.FullName) -ForegroundColor DarkYellow
        $script:Skipped++
        continue
    }
    $stats = Get-TreeStats -LiteralPath $item.FullName
    if ($stats.Newest -ge $Cutoff) { $script:Held++; continue }
    $tempCandidates += [pscustomobject]@{ Item = $item; Stats = $stats }
}
if ($tempCandidates.Count -eq 0) {
    Write-Host ("  none older than {0}" -f $Cutoff.ToString('yyyy-MM-dd HH:mm')) -ForegroundColor DarkGray
}
foreach ($entry in ($tempCandidates | Sort-Object { $_.Stats.Bytes } -Descending)) {
    $refusal = Test-SafeTarget -LiteralPath $entry.Item.FullName
    if ($refusal) {
        Write-Host ("  skipped  {0}  ({1})" -f $entry.Item.FullName, $refusal) -ForegroundColor DarkYellow
        $script:Skipped++
        continue
    }
    Add-Candidate -Category 'temp scratch' -Label $entry.Item.FullName -Bytes $entry.Stats.Bytes `
        -Reason ("Ferrous test scratch; last write {0}" -f $entry.Stats.Newest.ToString('yyyy-MM-dd HH:mm')) `
        -Items @($entry.Item.FullName)
}

# 5. Windows Error Reporting folders (Windows-managed; only old ones).
Write-Section 'WER ReportArchive / ReportQueue'
$werRoots = @(
    'C:\ProgramData\Microsoft\Windows\WER\ReportArchive',
    'C:\ProgramData\Microsoft\Windows\WER\ReportQueue'
)
$werFound = 0
foreach ($werRoot in $werRoots) {
    if (-not (Test-Path -LiteralPath $werRoot)) {
        Write-Host ("  absent   {0}" -f $werRoot) -ForegroundColor DarkGray
        continue
    }
    $reports = @(Get-ChildItem -LiteralPath $werRoot -Directory -Force -ErrorAction SilentlyContinue)
    if ($reports.Count -eq 0) {
        Write-Host ("  empty    {0}" -f $werRoot) -ForegroundColor DarkGray
        continue
    }
    foreach ($report in $reports) {
        $werFound++
        Add-PathCandidate -Category 'WER report' -Path $report.FullName `
            -Reason 'Windows Error Reporting entry; Windows recreates the folder'
    }
}
if ($werFound -eq 0) { Write-Host '  nothing to remove' -ForegroundColor DarkGray }

# 6. Optional: cargo registry tarballs (re-downloadable).
Write-Section 'Cargo registry cache (*.crate)'
if (-not $CargoRegistryCache) {
    $size = if ($CargoRegistryCacheDir -and (Test-Path -LiteralPath $CargoRegistryCacheDir)) {
        $all = @(Get-ChildItem -LiteralPath $CargoRegistryCacheDir -Recurse -File -Filter '*.crate' -ErrorAction SilentlyContinue)
        " ({0} tarball(s), {1}; pass -CargoRegistryCache to offer)" -f $all.Count, (Format-Size ($all | Measure-Object Length -Sum).Sum)
    } else { ' (not found)' }
    Write-Host ("  off      {0}{1}" -f $CargoRegistryCacheDir, $size) -ForegroundColor DarkGray
} elseif (-not $CargoRegistryCacheDir -or -not (Test-Path -LiteralPath $CargoRegistryCacheDir)) {
    Write-Host '  absent   cargo registry cache not found' -ForegroundColor DarkGray
} else {
    $crates = @(Get-ChildItem -LiteralPath $CargoRegistryCacheDir -Recurse -File -Filter '*.crate' -ErrorAction SilentlyContinue |
        Where-Object { $_.LastWriteTime -lt $Cutoff })
    if ($crates.Count -eq 0) {
        Write-Host '  none' -ForegroundColor DarkGray
    } else {
        $bytes = ($crates | Measure-Object Length -Sum).Sum
        Write-Host ("  {0} tarball(s) older than the cutoff, {1}" -f $crates.Count, (Format-Size $bytes)) -ForegroundColor DarkGray
        Add-Candidate -Category 'cargo cache' `
            -Label ("{0} *.crate tarballs under {1}" -f $crates.Count, $CargoRegistryCacheDir) `
            -Bytes $bytes `
            -Reason 'cargo re-downloads a tarball when it is next needed' `
            -Items @($crates | ForEach-Object { $_.FullName })
    }
}

# ---------------------------------------------------------------------------
# Report / remove
# ---------------------------------------------------------------------------

$totalBytes = ($script:Candidates | Measure-Object Bytes -Sum).Sum
if ($null -eq $totalBytes) { $totalBytes = 0 }

Write-Host ''
if ($script:Candidates.Count -eq 0) {
    Write-Host 'Nothing to remove.' -ForegroundColor Green
} else {
    Write-Host ("{0} candidate(s), {1} reclaimable:" -f $script:Candidates.Count, (Format-Size $totalBytes)) -ForegroundColor Yellow
    $lastCategory = $null
    foreach ($candidate in $script:Candidates) {
        if ($candidate.Category -ne $lastCategory) {
            Write-Host ''
            Write-Host ("  [{0}]" -f $candidate.Category) -ForegroundColor Cyan
            $lastCategory = $candidate.Category
        }
        Write-Host ('  {0,10}  {1}' -f (Format-Size $candidate.Bytes), $candidate.Label)
        Write-Host ('              {0}' -f $candidate.Reason) -ForegroundColor DarkGray
    }
}

if ($script:Held -gt 0) {
    Write-Host ''
    Write-Host ("{0} temp item(s) held back: something in them was written within the last {1} day(s) (-OlderThanDays {1})." -f
        $script:Held, $OlderThanDays) -ForegroundColor DarkGray
}
if ($script:Skipped -gt 0) {
    Write-Host ("{0} item(s) skipped by the safety rules." -f $script:Skipped) -ForegroundColor DarkGray
}

if (-not $Apply) {
    Write-Host ''
    Write-Host 'Dry run: nothing was deleted. Re-run with -Apply to remove the list above.' -ForegroundColor Green
    if ($script:Candidates.Count -eq 0) { exit 0 }
    exit 0
}

$removedCount = 0
$removedBytes = 0
foreach ($candidate in $script:Candidates) {
    $ok = $true
    foreach ($item in $candidate.Items) {
        if (-not $PSCmdlet.ShouldProcess($item, 'Remove')) { $ok = $false; continue }
        try {
            Remove-Item -LiteralPath $item -Recurse -Force -ErrorAction Stop
            $removedCount++
        } catch [System.IO.IOException], [System.UnauthorizedAccessException] {
            Write-Warning "In use, skipped: $item ($($_.Exception.Message))"
            $ok = $false
            $script:Skipped++
        } catch {
            Write-Warning "Failed to remove: $item ($($_.Exception.Message))"
            $ok = $false
            $script:Failures++
        }
    }
    if ($ok) { $removedBytes += $candidate.Bytes }
}

$freeAfter = @{}
foreach ($drive in $script:Drives) { $freeAfter[$drive] = Get-FreeSpace -Root $drive }

Write-Host ''
Write-Host ("Removed {0} item(s), about {1}." -f $removedCount, (Format-Size $removedBytes)) -ForegroundColor Green
Write-Host ("Free space before: " + (Write-FreeSpace -Snapshot $freeBefore))
Write-Host ("Free space after:  " + (Write-FreeSpace -Snapshot $freeAfter)) -ForegroundColor Green
foreach ($drive in ($script:Drives | Sort-Object)) {
    $before = $freeBefore[$drive]
    $after = $freeAfter[$drive]
    if ($null -eq $before -or $null -eq $after) { continue }
    $delta = $after - $before
    # Below 1 MB the figure is other processes writing, not this cleanup.
    if ([math]::Abs($delta) -lt 1MB) { continue }
    Write-Host ("  {0} {1}{2:N2} GB" -f ($drive -replace '\\$', ''), $(if ($delta -gt 0) { '+' } else { '' }), ($delta / 1GB))
}

if ($script:Failures -gt 0) {
    Write-Host ''
    Write-Host ("{0} removal(s) failed." -f $script:Failures) -ForegroundColor Red
    exit 1
}

Write-Host ''
Write-Host 'Done.' -ForegroundColor Green
exit 0
