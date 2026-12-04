#requires -Version 5.1
<#
.SYNOPSIS
    Check that every list of staged payload files agrees.

.DESCRIPTION
    The Qt payload is described in four places:

      tools/package-qt.ps1        names it copies into $Staging, and names it
                                  then Assert-StagedFile's in that folder
      ui-qt/CMakeLists.txt        names it copies next to ferrous_qt.exe
      installer/FerrousQt.iss     names in the compile-time FileExists guard
      .github/workflows/qt.yml    -p crates in the "Build every staged FFI
                                  crate" and "Test every staged FFI crate" steps

    Nothing used to compare them, so the installer guard silently kept checking
    ten of fifteen DLLs. This script extracts all six sets, maps cargo crate
    names to DLL names through the table below, and fails on any disagreement.
    The non-FFI bundled binaries (ffmpeg.exe, ferrous_vcam.dll,
    ferrous-obs-host.exe) are checked for the same three places: staged,
    asserted and installer-guarded.

    Read-only: no writes, no cargo, no cmake, no network.

    Exit codes:
      0  all lists agree
      1  drift (the output names each list, the missing DLLs and file:line)
      2  parse failure (a list moved/renamed, or a name is not in the table)

.PARAMETER RepoRoot
    Repository root to inspect. Defaults to the parent of this script's folder;
    pass another path to check a copy of the tree.

.EXAMPLE
    pwsh -NoProfile -File tools/check-payload-parity.ps1
    pwsh -NoProfile -File tools/check-payload-parity.ps1 -Verbose
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = 'Stop'
$RepoRoot = [IO.Path]::GetFullPath($RepoRoot)

# ---------------------------------------------------------------------------
# Crate -> DLL mapping.
#
# Each name is the crate's [lib] name in crates/<crate>/Cargo.toml with '.dll'
# appended; it is written out instead of derived with a string replace so that
# a crate that stops producing a cdylib, or a DLL that no crate produces, is a
# visible edit here rather than a silent guess. A crate used in any list must
# have a row (otherwise this script exits 2).
# ---------------------------------------------------------------------------
$CrateDll = [ordered]@{
    'ferrous-ffi'                 = 'ferrous_ffi.dll'
    'ferrous-tiktok-ffi'          = 'ferrous_tiktok_ffi.dll'
    'ferrous-vst3-ffi'            = 'ferrous_vst3_ffi.dll'
    'ferrous-autotune-ffi'        = 'ferrous_autotune_ffi.dll'
    'ferrous-config-ffi'          = 'ferrous_config_ffi.dll'
    'ferrous-obsimport-ffi'       = 'ferrous_obsimport_ffi.dll'
    'ferrous-preflight-ffi'       = 'ferrous_preflight_ffi.dll'
    'ferrous-diagnostics-ffi'     = 'ferrous_diagnostics_ffi.dll'
    'ferrous-migrate-ffi'         = 'ferrous_migrate_ffi.dll'
    'ferrous-filters-ffi'         = 'ferrous_filters_ffi.dll'
    'ferrous-multiview-ffi'       = 'ferrous_multiview_ffi.dll'
    'ferrous-vertical-ffi'        = 'ferrous_vertical_ffi.dll'
    'ferrous-hotkeys-ffi'         = 'ferrous_hotkeys_ffi.dll'
    'ferrous-remote-ffi'          = 'ferrous_remote_ffi.dll'
    'ferrous-remote-dispatch-ffi' = 'ferrous_remote_dispatch_ffi.dll'
}
$KnownDlls = @($CrateDll.Values)

$PackageScript = Join-Path $RepoRoot 'tools\package-qt.ps1'
$CmakeLists = Join-Path $RepoRoot 'ui-qt\CMakeLists.txt'
$IssScript = Join-Path $RepoRoot 'installer\FerrousQt.iss'
$Workflow = Join-Path $RepoRoot '.github\workflows\qt.yml'

# ---------------------------------------------------------------------------
# Extraction helpers
# ---------------------------------------------------------------------------

function Get-DisplayPath {
    param([Parameter(Mandatory)][string]$Path)
    $full = [IO.Path]::GetFullPath($Path)
    if ($full.StartsWith($RepoRoot, [StringComparison]::OrdinalIgnoreCase)) {
        return ($full.Substring($RepoRoot.Length).TrimStart('\', '/') -replace '\\', '/')
    }
    return $full
}

function Read-SourceLines {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Description
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "$Description not found: $Path"
    }
    $numbered = New-Object System.Collections.Generic.List[object]
    $index = 0
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        $index++
        $numbered.Add([pscustomobject]@{ Line = $index; Text = $line })
    }
    if ($numbered.Count -eq 0) {
        throw "$Description is empty: $Path"
    }
    return ,$numbered.ToArray()
}

function Select-ListNames {
    param(
        [Parameter(Mandatory)][object[]]$NumberedLines,
        [Parameter(Mandatory)][string]$Pattern,
        [Parameter(Mandatory)][string]$What
    )
    $entries = New-Object System.Collections.Generic.List[object]
    $seen = @{}
    foreach ($item in $NumberedLines) {
        $match = [regex]::Match($item.Text, $Pattern)
        if (-not $match.Success) {
            continue
        }
        $name = $match.Groups[1].Value
        if (-not $seen.ContainsKey($name)) {
            $seen[$name] = $true
            $entries.Add([pscustomobject]@{ Name = $name; Line = $item.Line })
        }
    }
    if ($entries.Count -eq 0) {
        throw "no $What found (the file layout changed; looked for '$Pattern')"
    }
    return ,$entries.ToArray()
}

function Get-WorkflowStep {
    param(
        [Parameter(Mandatory)][object[]]$NumberedLines,
        [Parameter(Mandatory)][string]$StepName
    )
    $start = -1
    for ($i = 0; $i -lt $NumberedLines.Count; $i++) {
        if ($NumberedLines[$i].Text -match ('^\s*-\s+name:\s*' + [regex]::Escape($StepName) + '\s*$')) {
            $start = $i
            break
        }
    }
    if ($start -lt 0) {
        throw "workflow step not found: '$StepName'"
    }
    $body = New-Object System.Collections.Generic.List[object]
    for ($i = $start + 1; $i -lt $NumberedLines.Count; $i++) {
        $text = $NumberedLines[$i].Text
        # Steps sit at six spaces with "- name:"/"- uses:"; anything at that
        # indentation starts the next step (or the next job).
        if ($text -match '^ {0,6}- ') {
            break
        }
        $body.Add($NumberedLines[$i])
    }
    if ($body.Count -eq 0) {
        throw "workflow step '$StepName' has no body"
    }
    return ,$body.ToArray()
}

function Assert-KnownDll {
    param(
        [Parameter(Mandatory)][object[]]$Entries,
        [Parameter(Mandatory)][string]$File,
        [Parameter(Mandatory)][string]$ListName
    )
    foreach ($entry in $Entries) {
        if ($KnownDlls -cnotcontains $entry.Name) {
            throw ("$File`:$($entry.Line) lists '$($entry.Name)' ($ListName), which no crate " +
                'in the crate -> DLL table produces. Add the crate row to ' +
                'tools/check-payload-parity.ps1 or fix the name.')
        }
    }
}

function Convert-CrateToDll {
    param(
        [Parameter(Mandatory)][string]$Crate,
        [Parameter(Mandatory)][string]$File,
        [Parameter(Mandatory)][int]$Line
    )
    if (-not $CrateDll.Contains($Crate)) {
        throw ("$File`:$Line names crate '$Crate', which has no row in the crate -> DLL " +
            'table in tools/check-payload-parity.ps1. Add the crate there first.')
    }
    return $CrateDll[$Crate]
}

# ---------------------------------------------------------------------------
# Build the six lists
# ---------------------------------------------------------------------------

try {
    $lists = New-Object System.Collections.Generic.List[object]

    # -- tools/package-qt.ps1: staged names -------------------------------
    $packageLines = Read-SourceLines $PackageScript 'tools/package-qt.ps1'
    $packagePath = Get-DisplayPath $PackageScript
    $staged = Select-ListNames -NumberedLines $packageLines -What 'staged FFI DLL' `
        -Pattern "Copy-Item\b[^\r\n]*-Destination \(Join-Path \`$Staging '(ferrous[a-z0-9_]*_ffi\.dll)'\)"
    Assert-KnownDll $staged $packagePath 'package-qt staged'
    $lists.Add([pscustomobject]@{
            Key = 'pkg-staged'; Name = 'package-qt staged'; File = $packagePath
            Anchor = $staged[0].Line; Entries = $staged
        })

    # -- tools/package-qt.ps1: Assert-StagedFile names --------------------
    $asserted = Select-ListNames -NumberedLines $packageLines -What 'Assert-StagedFile FFI DLL' `
        -Pattern "^\s*Assert-StagedFile\s+\`$Staging\s+'(ferrous[a-z0-9_]*_ffi\.dll)'"
    Assert-KnownDll $asserted $packagePath 'package-qt asserted'
    $lists.Add([pscustomobject]@{
            Key = 'pkg-assert'; Name = 'package-qt asserted'; File = $packagePath
            Anchor = $asserted[0].Line; Entries = $asserted
        })

    # -- ui-qt/CMakeLists.txt: copy destinations next to the exe ----------
    $cmakeLines = Read-SourceLines $CmakeLists 'ui-qt/CMakeLists.txt'
    $cmakePath = Get-DisplayPath $CmakeLists
    $cmake = Select-ListNames -NumberedLines $cmakeLines -What 'CMake FFI copy destination' `
        -Pattern '\$<TARGET_FILE_DIR:ferrous_qt>/(ferrous[a-z0-9_]*_ffi\.dll)'
    Assert-KnownDll $cmake $cmakePath 'cmake'
    $lists.Add([pscustomobject]@{
            Key = 'cmake'; Name = 'cmake'; File = $cmakePath
            Anchor = $cmake[0].Line; Entries = $cmake
        })

    # -- installer/FerrousQt.iss: compile-time payload guard --------------
    $issLines = Read-SourceLines $IssScript 'installer/FerrousQt.iss'
    $issPath = Get-DisplayPath $IssScript
    $iss = Select-ListNames -NumberedLines $issLines -What 'installer payload guard' `
        -Pattern "#if\s+!FileExists\(PayloadCheckDir\s*\+\s*'\\(ferrous[a-z0-9_]*_ffi\.dll)'\)"
    Assert-KnownDll $iss $issPath 'iss'
    $lists.Add([pscustomobject]@{
            Key = 'iss'; Name = 'iss'; File = $issPath
            Anchor = $iss[0].Line; Entries = $iss
        })

    # -- .github/workflows/qt.yml: build and test crate lists -------------
    $workflowLines = Read-SourceLines $Workflow '.github/workflows/qt.yml'
    $workflowPath = Get-DisplayPath $Workflow
    foreach ($stepName in @('Build every staged FFI crate', 'Test every staged FFI crate')) {
        $key = if ($stepName.StartsWith('Build')) { 'ci-build' } else { 'ci-test' }
        $label = switch ($key) {
            'ci-build' { 'ci build' }
            'ci-test' { 'ci test' }
        }
        $step = Get-WorkflowStep -NumberedLines $workflowLines -StepName $stepName
        $crates = Select-ListNames -NumberedLines $step -What '"-p ferrous-*-ffi" crate' `
            -Pattern '\-p\s+(ferrous(?:-[a-z0-9]+)*-ffi)\b'
        $anchor = $crates[0].Line
        $dlls = New-Object System.Collections.Generic.List[object]
        foreach ($crate in $crates) {
            $dll = Convert-CrateToDll $crate.Name $workflowPath $crate.Line
            $dlls.Add([pscustomobject]@{ Name = $dll; Line = $crate.Line })
        }
        Assert-KnownDll $dlls.ToArray() $workflowPath $label
        $lists.Add([pscustomobject]@{
                Key = $key; Name = $label; File = $workflowPath
                Anchor = $anchor; Entries = $dlls.ToArray()
            })
    }
} catch {
    Write-Host ("check-payload-parity: cannot parse the payload lists: " +
        $_.Exception.Message) -ForegroundColor Red
    exit 2
}

# ---------------------------------------------------------------------------
# Compare
# ---------------------------------------------------------------------------

$union = New-Object System.Collections.Generic.List[string]
foreach ($list in $lists) {
    foreach ($entry in $list.Entries) {
        if (-not $union.Contains($entry.Name)) {
            $union.Add($entry.Name)
        }
    }
}
$allNames = @($union | Sort-Object)

foreach ($list in $lists) {
    Write-Verbose ("{0} ({1}:{2}): {3}" -f $list.Name, $list.File, $list.Anchor,
        (($list.Entries | ForEach-Object { $_.Name } | Sort-Object) -join ', '))
}

$drift = New-Object System.Collections.Generic.List[object]
foreach ($list in $lists) {
    $missing = @($allNames | Where-Object { -not ($list.Entries.Name -contains $_) })
    if ($missing.Count -gt 0) {
        $drift.Add([pscustomobject]@{ List = $list; Missing = $missing })
    }
}

if ($drift.Count -gt 0) {
    Write-Host ("payload FFI lists disagree ({0} distinct DLLs):" -f $allNames.Count) -ForegroundColor Red
    foreach ($list in $lists) {
        Write-Host ("  {0}: {1} names  {2}:{3}" -f $list.Name, $list.Entries.Count,
            $list.File, $list.Anchor)
    }
    foreach ($item in $drift) {
        Write-Host ''
        Write-Host ("{0} is missing ({1}:{2}):" -f $item.List.Name, $item.List.File,
            $item.List.Anchor) -ForegroundColor Yellow
        foreach ($name in $item.Missing) {
            $elsewhere = $null
            foreach ($other in $lists) {
                $hit = $other.Entries | Where-Object { $_.Name -eq $name } | Select-Object -First 1
                if ($hit) {
                    $elsewhere = '{0}:{1}' -f $other.File, $hit.Line
                    break
                }
            }
            $suffix = if ($elsewhere) { "  (listed at $elsewhere)" } else { '' }
            Write-Host ("  {0}{1}" -f $name, $suffix)
        }
    }
    Write-Host ''
    Write-Host ('Fix: the staged DLL name must appear in all four files (tools/package-qt.ps1, ' +
        'ui-qt/CMakeLists.txt, installer/FerrousQt.iss, .github/workflows/qt.yml).') -ForegroundColor Red
    exit 1
}

$byKey = @{}
foreach ($list in $lists) {
    $byKey[$list.Key] = $list
}

# ---------------------------------------------------------------------------
# Bundled non-FFI binaries: the same three files must agree on them too.
#
# ffmpeg.exe, ferrous_vcam.dll (the virtual camera source) and
# ferrous-obs-host.exe (the OBS plugin host) are not FFI DLLs and have no crate
# row, but a package missing one installs a shell that cannot record, cannot
# provide the virtual camera, or cannot run OBS plugin sources, so they get the
# same drift check as the FFI list.
# ---------------------------------------------------------------------------
$bundled = @(
    @{
        Name       = 'ffmpeg.exe'
        Package    = 'Join-Path \$Staging ''ffmpeg\.exe'''
        Asserted   = "Assert-StagedFile \`$Staging 'ffmpeg\.exe'"
        Guard      = 'PayloadCheckDir \+ ''\\ffmpeg\.exe'''
        Files      = @(
            @{ Path = 'tools/package-qt.ps1'; Pattern = 'Join-Path \$Staging ''ffmpeg\.exe''' },
            @{ Path = 'tools/package-qt.ps1'; Pattern = "Assert-StagedFile \`$Staging 'ffmpeg\.exe'" },
            @{ Path = 'installer/FerrousQt.iss'; Pattern = 'PayloadCheckDir \+ ''\\ffmpeg\.exe''' }
        )
    },
    @{
        # ferrous-vcam-source's cdylib, staged under the name the app and the
        # Frame Server load. The installer registers it (installer/FerrousQt.iss).
        Name       = 'ferrous_vcam.dll'
        Package    = 'Join-Path \$Staging ''ferrous_vcam\.dll'''
        Asserted   = "Assert-StagedFile \`$Staging 'ferrous_vcam\.dll'"
        Guard      = 'PayloadCheckDir \+ ''\\ferrous_vcam\.dll'''
        Files      = @(
            @{ Path = 'tools/package-qt.ps1'; Pattern = 'Join-Path \$Staging ''ferrous_vcam\.dll''' },
            @{ Path = 'tools/package-qt.ps1'; Pattern = "Assert-StagedFile \`$Staging 'ferrous_vcam\.dll'" },
            @{ Path = 'installer/FerrousQt.iss'; Pattern = 'PayloadCheckDir \+ ''\\ferrous_vcam\.dll''' }
        )
    },
    @{
        # ferrous_obs::host_path() looks beside the exe, so it ships in the
        # package root next to ferrous_qt.exe.
        Name       = 'ferrous-obs-host.exe'
        Package    = 'Join-Path \$Staging ''ferrous-obs-host\.exe'''
        Asserted   = "Assert-StagedFile \`$Staging 'ferrous-obs-host\.exe'"
        Guard      = 'PayloadCheckDir \+ ''\\ferrous-obs-host\.exe'''
        Files      = @(
            @{ Path = 'tools/package-qt.ps1'; Pattern = 'Join-Path \$Staging ''ferrous-obs-host\.exe''' },
            @{ Path = 'tools/package-qt.ps1'; Pattern = "Assert-StagedFile \`$Staging 'ferrous-obs-host\.exe'" },
            @{ Path = 'installer/FerrousQt.iss'; Pattern = 'PayloadCheckDir \+ ''\\ferrous-obs-host\.exe''' }
        )
    }
)
$missingBundled = @()
foreach ($item in $bundled) {
    foreach ($file in $item.Files) {
        $full = Join-Path $RepoRoot $file.Path
        if (-not (Test-Path -LiteralPath $full)) {
            Write-Host ("Cannot check $($item.Name): $($file.Path) is missing.") -ForegroundColor Red
            exit 2
        }
        if (-not (Select-String -LiteralPath $full -Pattern $file.Pattern)) {
            $missingBundled += "$($item.Name) in $($file.Path)"
        }
    }
}
if ($missingBundled.Count -gt 0) {
    Write-Host 'Bundled payload drift:' -ForegroundColor Red
    foreach ($entry in $missingBundled) { Write-Host "  missing $entry" -ForegroundColor Yellow }
    Write-Host 'Fix: stage it in package-qt.ps1, assert it with Assert-StagedFile, and guard it in FerrousQt.iss.'
    exit 1
}

Write-Host ("bundled: {0} (staged + asserted + guarded)" -f (($bundled | ForEach-Object { $_.Name }) -join ', '))
Write-Host ("package-qt: {0} staged, {1} asserted | cmake: {2} | iss: {3} | ci build: {4}, ci test: {5}" -f
    $byKey['pkg-staged'].Entries.Count,
    $byKey['pkg-assert'].Entries.Count,
    $byKey['cmake'].Entries.Count,
    $byKey['iss'].Entries.Count,
    $byKey['ci-build'].Entries.Count,
    $byKey['ci-test'].Entries.Count)
exit 0
