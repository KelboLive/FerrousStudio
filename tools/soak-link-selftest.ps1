#Requires -Version 7.0
<#
.SYNOPSIS
    Synthetic checks for tools/soak-link.ps1's analysis helpers.

.DESCRIPTION
    Loads the real helper functions out of soak-link.ps1 (no run, no process) and exercises the
    gates that are easy to get wrong with synthetic series: the static-encode target/boundary rule,
    the rate epsilon, the quality-step reversals, and the sender-field parser.

    Exit 0 = every assertion passed; 1 = at least one failed. Intended to run before/after a soak
    change, not as a substitute for the loopback or the pair run.
#>
$ErrorActionPreference = 'Stop'
$script:Failures = 0

function Assert-That([string]$Name, $Actual, $Expected) {
    $ok = if ($null -eq $Expected -and $null -eq $Actual) { $true }
    elseif ($null -eq $Expected -or $null -eq $Actual) { $false }
    else { [string]$Actual -eq [string]$Expected }
    if ($ok) { Write-Host ("ok   {0}" -f $Name) }
    else {
        Write-Host ("FAIL {0} (actual={1} expected={2})" -f $Name, $Actual, $Expected) -ForegroundColor Red
        $script:Failures++
    }
}

$scriptPath = Join-Path $PSScriptRoot 'soak-link.ps1'
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    (Resolve-Path -LiteralPath $scriptPath), [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) {
    throw ("soak-link.ps1 has parse errors: {0}" -f (($errors | ForEach-Object { $_.Message }) -join '; '))
}

# The helpers and the top-level constants they default to. Nothing else in soak-link.ps1 executes.
$wanted = @('Test-RateAtMost', 'Test-RateAtLeast', 'Get-StaticRateVerdict',
    'Get-LineField', 'Get-FieldLast', 'Test-FieldPresent', 'Get-QualityTransitions')
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true)) {
    if ($fn.Name -in $wanted) { Invoke-Expression $fn.Extent.Text }
}
foreach ($stmt in $ast.EndBlock.Statements) {
    if ($stmt -is [System.Management.Automation.Language.AssignmentStatementAst] -and
        $stmt.Left.Extent.Text -in @('$script:StatsLinePatterns', '$RateEpsilon', '$StaticEncodesPerSecTarget')) {
        Invoke-Expression $stmt.Extent.Text
    }
}

# --- Rate comparisons: exact/rounding passes, a real excess fails ------------------------------
Assert-That 'rate exactly at limit passes' (Test-RateAtMost 2.0 2.0) $true
Assert-That 'rate limit + double rounding passes' (Test-RateAtMost (2.0 + 4.44e-16) 2.0) $true
Assert-That 'rate limit + 2x epsilon fails' (Test-RateAtMost (2.0 + 2e-9) 2.0) $false
Assert-That 'floor exactly at limit passes' (Test-RateAtLeast 30.0 30.0) $true
Assert-That 'floor - 2x epsilon fails' (Test-RateAtLeast (30.0 - 2e-9) 30.0) $false

# --- Static encode target: 1/s, +1 frame per window, +1 frame over the run ---------------------
function New-FakeRate([int[]]$FramesPerWindow) {
    $windows = [System.Collections.Generic.List[object]]::new()
    $total = 0.0
    foreach ($n in $FramesPerWindow) {
        $windows.Add([pscustomobject]@{ Frames = [double]$n; Seconds = 1.0; Rate = [double]$n })
        $total += $n
    }
    [pscustomobject]@{
        Samples = $windows.Count
        Mean    = $total / $windows.Count
        Max     = ($FramesPerWindow | Measure-Object -Maximum).Maximum
        P95     = 1.0
        Frames  = $total
        Seconds = [double]$windows.Count
        Windows = @($windows)
    }
}
# The documented target is one real encode/s (docs/archive/wip/link-soak/REPORT.md:80/:170); a window may
# add one boundary frame and the run may add one. The 2/s value is only the hard ceiling.
Assert-That 'static exactly at target passes' `
    (Get-StaticRateVerdict (New-FakeRate @(1, 1, 1, 1, 1, 1, 1, 1, 1, 1)) 1.0 2.0).Ok $true
Assert-That 'static one boundary frame passes' `
    (Get-StaticRateVerdict (New-FakeRate @(1, 1, 1, 1, 1, 1, 1, 1, 1, 2)) 1.0 2.0).Ok $true
Assert-That 'static target+1 sustained fails' `
    (Get-StaticRateVerdict (New-FakeRate @(2, 2, 2, 2, 2, 2, 2, 2, 2, 2)) 1.0 2.0).Ok $false
Assert-That 'static two boundary frames fails' `
    (Get-StaticRateVerdict (New-FakeRate @(2, 2, 1, 1, 1, 1, 1, 1, 1, 1)) 1.0 2.0).Ok $false
Assert-That 'static full-rate re-encode fails' `
    (Get-StaticRateVerdict (New-FakeRate @(60, 1, 1, 1, 1, 1, 1, 1, 1, 1)) 1.0 2.0).Ok $false
Assert-That 'static exactly at the 2/s ceiling passes' `
    (Get-StaticRateVerdict (New-FakeRate @(2)) 1.0 2.0).Ok $true

# --- Quality reversals: a recovery burst is one direction, a hunt alternates -------------------
$points = [System.Collections.Generic.List[object]]::new()
foreach ($step in @(
        @{ t = 0; d = 0; u = 0 }, @{ t = 10; d = 2; u = 0 }, @{ t = 20; d = 2; u = 1 },
        @{ t = 30; d = 3; u = 1 }, @{ t = 40; d = 3; u = 2 }, @{ t = 50; d = 4; u = 2 },
        @{ t = 60; d = 4; u = 3 })) {
    $points.Add([pscustomobject]@{ wall_ms = ($step.t * 1000); quality_down_steps = $step.d; quality_up_steps = $step.u })
}
Assert-That 'quality reversals count the hunt' (Get-QualityTransitions $points 60).MaxWindow 5
Assert-That 'quality raw steps count every step' (Get-QualityTransitions $points 60).MaxSteps 7

# --- Field parser: direct key, stats_line fallback, and a missing field is null ----------------
$direct = [pscustomobject]@{ frames_encode_shed = 5; quality_target = 85; estimate_kbps = 3900; write_stall_ms = 12 }
$line = [pscustomobject]@{ stats_line = 'clients 1 | joins 1 | sent 9 dropped 0 skipped 8 (in-flight 3 shed 5) static 0 | 4000 kbps | quality 78 of 85 (floor 60, steps 2/1) | wire 3900 kbps (est 3810 kbps/client, stall 14 ms) | queue 0 KB (max/client 0 KB) / 0 video (max 0) | kernel buffers 64 / 128 KB | gpu-yuv 0 bgra 1 | orderer stalls 0' }
Assert-That 'direct field' (Get-LineField $direct 'frames_encode_shed') 5
Assert-That 'stats_line field' (Get-LineField $line 'frames_encode_shed') 5
Assert-That 'stats_line estimate' (Get-LineField $line 'estimate_kbps') 3810
Assert-That 'missing field is null' (Get-LineField ([pscustomobject]@{ other = 1 }) 'frames_encode_shed') $null
Assert-That 'last non-null field' (Get-FieldLast @($direct, [pscustomobject]@{ other = 1 }) 'quality_target') 85

if ($script:Failures -gt 0) {
    Write-Host ("RESULT=FAIL ({0})" -f $script:Failures) -ForegroundColor Red
    exit 1
}
Write-Host 'RESULT=PASS'
exit 0
