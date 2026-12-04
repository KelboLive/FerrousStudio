#requires -Version 5.1
<#
.SYNOPSIS
    Check that every remaining copy of the Qt payload list agrees with
    installer/payload.manifest.json.

.DESCRIPTION
    The payload list has one source of truth: installer/payload.manifest.json.
    tools/package-qt.ps1 reads it, tools/check-payload.ps1 audits the staged
    folder against it, and installer/payload.files.iss is generated from it.

    Some derived copies cannot be removed in this repository yet:

      ui-qt/CMakeLists.txt      post-build copies next to the development exe
                                (CMake cannot be changed here; four UI agents
                                own that file). Duplicate, checked for drift.
      .github/workflows/qt.yml  the -p crate build/test lists and the two
                                snapshot $required arrays. The workflow is out
                                of this task's file set; the crate lists are
                                checked for drift and the snapshot arrays are
                                reported as warnings.
      tools/package-qt.ps1      no longer holds a list: it stages manifest
                                entries. Checked for regressions.
      installer/FerrousQt.iss   reads the generated include; the hand-written
                                guards were removed. Checked for regressions.

    Exit codes:
      0  manifests and derived copies agree
      1  drift (the output names the file and the missing/extra names)
      2  parse failure (the manifest or a derived list moved/renamed)
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = 'Stop'
$RepoRoot = [IO.Path]::GetFullPath($RepoRoot)

. (Join-Path $PSScriptRoot 'payload-manifest.ps1')

function Read-Lines {
    param([string]$Path, [string]$What)
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "$What not found: $Path"
    }
    $lines = New-Object System.Collections.Generic.List[object]
    $index = 0
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        $index++
        $lines.Add([pscustomobject]@{ Line = $index; Text = $line })
    }
    return ,$lines.ToArray()
}

function Get-UnexpectedNames {
    param([string[]]$Expected, [string[]]$Actual)
    return @($Actual | Where-Object { $Expected -cnotcontains $_ } | Sort-Object -Unique)
}

function Get-MissingNames {
    param([string[]]$Expected, [string[]]$Actual)
    return @($Expected | Where-Object { $Actual -cnotcontains $_ } | Sort-Object)
}

function Get-WorkflowStepLines {
    param([object[]]$NumberedLines, [string]$StepName)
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
        if ($NumberedLines[$i].Text -match '^ {0,6}- ') { break }
        $body.Add($NumberedLines[$i])
    }
    return ,$body.ToArray()
}

function Get-QuotedArray {
    <#
    .SYNOPSIS
        Collect the quoted strings in the first @( ... ) block of a step body.
    #>
    param([object[]]$StepLines)
    $inArray = $false
    $depth = 0
    $names = New-Object System.Collections.Generic.List[string]
    foreach ($line in $StepLines) {
        $text = $line.Text
        if (-not $inArray) {
            if ($text -match '@\(\s*$') {
                $inArray = $true
                $depth = 1
            }
            continue
        }
        $depth += ([regex]::Matches($text, '\(')).Count
        $depth -= ([regex]::Matches($text, '\)')).Count
        foreach ($match in [regex]::Matches($text, "'([^']+)'")) {
            $names.Add($match.Groups[1].Value)
        }
        if ($depth -le 0) { break }
    }
    return $names.ToArray()
}

try {
    $manifestPath = Get-PayloadManifestPath -RepoRoot $RepoRoot
    $manifest = Import-PayloadManifest -Path $manifestPath
    $ffiDlls = @(Get-PayloadFfiDlls -Manifest $manifest)
    $crates = @(Get-PayloadFfiCrates -Manifest $manifest)

    $includePath = Join-Path (Join-Path $RepoRoot 'installer') 'payload.files.iss'
    $expectedInclude = New-PayloadIssInclude -Manifest $manifest
    $actualInclude = if (Test-Path -LiteralPath $includePath) {
        [IO.File]::ReadAllText($includePath)
    } else {
        $null
    }
    if ($null -eq $actualInclude) {
        throw "installer/payload.files.iss is missing; run tools/update-payload-files.ps1"
    }
    if ($actualInclude -cne $expectedInclude) {
        Write-Host 'installer/payload.files.iss does not match installer/payload.manifest.json.' -ForegroundColor Red
        Write-Host 'Run: pwsh -NoProfile -File tools/update-payload-files.ps1'
        exit 1
    }

    # -- ui-qt/CMakeLists.txt ------------------------------------------------
    $cmakePath = Join-Path (Join-Path $RepoRoot 'ui-qt') 'CMakeLists.txt'
    $cmakeLines = Read-Lines $cmakePath 'ui-qt/CMakeLists.txt'
    $cmakeDlls = New-Object System.Collections.Generic.List[string]
    foreach ($line in $cmakeLines) {
        foreach ($match in [regex]::Matches($line.Text,
                '\$<TARGET_FILE_DIR:ferrous_qt>/(ferrous[a-z0-9_]*_ffi\.dll)')) {
            if (-not $cmakeDlls.Contains($match.Groups[1].Value)) {
                $cmakeDlls.Add($match.Groups[1].Value)
            }
        }
    }
    if ($cmakeDlls.Count -eq 0) {
        throw 'ui-qt/CMakeLists.txt has no ferrous_*_ffi.dll copy destinations; the layout changed.'
    }
    $cmakeDrift = @()
    $missing = Get-MissingNames -Expected $ffiDlls -Actual $cmakeDlls.ToArray()
    $extra = Get-UnexpectedNames -Expected $ffiDlls -Actual $cmakeDlls.ToArray()
    if ($missing.Count -gt 0) { $cmakeDrift += "CMake is missing: $($missing -join ', ')" }
    if ($extra.Count -gt 0) { $cmakeDrift += "CMake has extra: $($extra -join ', ')" }

    # -- .github/workflows/qt.yml -------------------------------------------
    $workflowPath = Join-Path (Join-Path $RepoRoot '.github') 'workflows\qt.yml'
    $workflowLines = Read-Lines $workflowPath '.github/workflows/qt.yml'
    $ciCrates = @()
    foreach ($stepName in @('Build every staged FFI crate', 'Test every staged FFI crate')) {
        $step = Get-WorkflowStepLines -NumberedLines $workflowLines -StepName $stepName
        $found = New-Object System.Collections.Generic.List[string]
        foreach ($line in $step) {
            foreach ($match in [regex]::Matches($line.Text, '\-p\s+(ferrous(?:-[a-z0-9]+)*-ffi)\b')) {
                $found.Add($match.Groups[1].Value)
            }
        }
        if ($found.Count -eq 0) {
            throw "workflow step '$stepName' has no '-p ferrous-*-ffi' crate list"
        }
        $ciCrates += $found.ToArray()
        $found = @($found | Sort-Object -Unique)
        $stepMissing = Get-MissingNames -Expected $crates -Actual $found
        $stepExtra = Get-UnexpectedNames -Expected $crates -Actual $found
        if ($stepMissing.Count -gt 0) { $cmakeDrift += "$stepName is missing: $($stepMissing -join ', ')" }
        if ($stepExtra.Count -gt 0) { $cmakeDrift += "$stepName has extra: $($stepExtra -join ', ')" }
    }

    # -- tools/package-qt.ps1 must read the manifest, not a list -------------
    $packagePath = Join-Path $PSScriptRoot 'package-qt.ps1'
    $packageLines = Read-Lines $packagePath 'tools/package-qt.ps1'
    $packageText = ($packageLines | ForEach-Object { $_.Text }) -join "`n"
    if ($packageText -notmatch 'payload-manifest\.ps1') {
        $cmakeDrift += 'tools/package-qt.ps1 does not dot-source tools/payload-manifest.ps1'
    }
    if ($packageText -notmatch 'check-payload\.ps1') {
        $cmakeDrift += 'tools/package-qt.ps1 does not run tools/check-payload.ps1'
    }
    $hardCodedAssert = @($packageLines | Where-Object {
            $_.Text -match "Assert-StagedFile\s+\`$Staging\s+'ferrous[a-z0-9_]*_ffi\.dll'"
        })
    if ($hardCodedAssert.Count -gt 0) {
        $cmakeDrift += ("tools/package-qt.ps1 still hard-codes FFI assertions at line(s) " +
            (($hardCodedAssert | ForEach-Object { $_.Line }) -join ', '))
    }

    # -- installer/FerrousQt.iss must use the generated guard ----------------
    $issPath = Join-Path (Join-Path $RepoRoot 'installer') 'FerrousQt.iss'
    $issLines = Read-Lines $issPath 'installer/FerrousQt.iss'
    $issText = ($issLines | ForEach-Object { $_.Text }) -join "`n"
    if ($issText -notmatch '#include\s+"payload\.files\.iss"') {
        $cmakeDrift += 'installer/FerrousQt.iss does not include payload.files.iss'
    }
    $issGuards = @($issLines | Where-Object { $_.Text -match "#if\s+!FileExists\(PayloadCheckDir" })
    if ($issGuards.Count -gt 0) {
        $cmakeDrift += ("installer/FerrousQt.iss has hand-written payload guards at line(s) " +
            (($issGuards | ForEach-Object { $_.Line }) -join ', ') +
            '; use installer/payload.files.iss instead')
    }

    # -- Known snapshot arrays in CI (warn only) ----------------------------
    $warnings = New-Object System.Collections.Generic.List[string]
    $manifestRoot = @($manifest.files | Where-Object {
            $_.stagedBy -eq 'package-qt' -and
            -not ([string]$_.path).Contains('/') -and
            ([string]$_.path -match '\.(dll|exe)$')
        } | ForEach-Object { [string]$_.path })
    foreach ($stepName in @('Stage payload with tools/package-qt.ps1', 'qt-deploy-check')) {
        $step = Get-WorkflowStepLines -NumberedLines $workflowLines -StepName $stepName
        $names = @(Get-QuotedArray -StepLines $step |
            Where-Object { $_ -match '\.(dll|exe)$' } |
            ForEach-Object { ($_ -replace '\\', '/') })
        if ($names.Count -eq 0) { continue }
        $stale = Get-UnexpectedNames -Expected (@($manifest.files | ForEach-Object { [string]$_.path })) -Actual $names
        $missingRoot = Get-MissingNames -Expected $manifestRoot -Actual $names
        if ($stale.Count -gt 0) {
            $warnings.Add("$stepName lists names that are not in the manifest: $($stale -join ', ')")
        }
        if ($missingRoot.Count -gt 0) {
            $warnings.Add("$stepName does not check: $($missingRoot -join ', ') (snapshot list in the workflow)")
        }
    }

    if ($cmakeDrift.Count -gt 0) {
        Write-Host 'payload list drift:' -ForegroundColor Red
        foreach ($entry in $cmakeDrift) { Write-Host "  - $entry" -ForegroundColor Yellow }
        Write-Host ''
        Write-Host ('Fix: installer/payload.manifest.json is authoritative. Update the derived copy, ' +
            'or remove it if it is no longer needed.') -ForegroundColor Red
        exit 1
    }

    foreach ($warning in $warnings) {
        Write-Warning $warning
    }

    Write-Host ("manifest : {0} files, {1} FFI DLLs, {2} licences" -f
        @($manifest.files).Count, $ffiDlls.Count, @($manifest.licences).Count)
    Write-Host ("derived  : installer guard current, cmake {0}/{1}, ci crates {2}/{3} (build+test)" -f
        $ffiDlls.Count, $ffiDlls.Count, $crates.Count, $crates.Count)
    Write-Host 'payload list parity passed.'
    exit 0
} catch {
    Write-Host ("check-payload-parity: cannot parse the payload lists: " +
        $_.Exception.Message) -ForegroundColor Red
    exit 2
}
