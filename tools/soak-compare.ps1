# Compare ferrous.soak v1 reports run to run.
#
# Takes two or more soak.json documents, compares every gate and sampled metric against a baseline,
# and writes a table with the delta and a verdict:
#
#   BETTER      a FAIL became PASS, or a directioned metric improved past its noise floor and 10 %
#   SAME        no change beyond the floor (or an informational field changed: shown, not judged)
#   WORSE       a directioned metric moved the wrong way past the floor or 10 %, but not both
#   REGRESSED   a gate that was not FAIL is now FAIL, OR a metric worsened past BOTH its absolute
#               noise floor and 10 % (the rule this script defines and prints)
#   UNMEASURED  a field is missing/null in one of the documents; a missing value is never a zero
#
# The regression rule (the same for every metric, with a per-metric absolute floor):
#
#   worsen = (candidate - baseline) for lower-is-better, (baseline - candidate) for higher-is-better
#   REGRESSED if worsen > floor  AND  abs(worsen / baseline) * 100 > -WorsenPct
#   WORSE     if worsen > 0      AND (worsen > floor OR the percentage test above)
#   BETTER    if improve > floor AND  abs(improve / baseline) * 100 > -WorsenPct
#   SAME      otherwise
#
# Counters (AcquireSync timeouts, stalls, device losses, queue overflows, remote failures) have a
# floor of 0: ANY increase is REGRESSED, any decrease BETTER, equal SAME. A baseline of zero makes
# the percentage infinite, so the absolute floor decides; 0 -> 0.5 s of window hang is WORSE, not
# REGRESSED, unless the metric's floor is below 0.5.
#
# Gates compare status, not the measured text:
#   candidate FAIL and baseline not FAIL            -> REGRESSED
#   candidate PASS and baseline FAIL                -> BETTER
#   either UNMEASURED (status or absent)            -> UNMEASURED
#   same status                                     -> SAME
#   N/A -> PASS (e.g. the stream was enabled)       -> SAME with a note
#
# Usage:
#   pwsh -File tools/soak-compare.ps1 -Baseline accepted/soak.json -Path new/soak.json
#   pwsh -File tools/soak-compare.ps1 accepted.json new-1.json new-2.json
#   pwsh -File tools/soak-compare.ps1 -Baseline accepted.json -Path a.json,b.json `
#       -OutJson out/compare.json -Markdown out/compare.md
#
# -WorsenPct (default 10) is the percentage half of the rule. -Quiet suppresses the console tables
# (the JSON/Markdown are still written). -Embedded omits the H1 so soak-app.ps1 can append the
# result under its own "## Comparison to baseline".
#
# Exit codes:
#   0  SAME or BETTER
#   1  WORSE (no hard regression)
#   2  REGRESSED
#   3  UNMEASURED (no regression, but at least one compared field was missing)
#   4  usage/input error (missing file, not a ferrous.soak v1 document, no candidate run)

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Candidate soak.json documents. If -Baseline is omitted, the first path is the baseline.
    [Parameter(Mandatory, Position = 0, ValueFromRemainingArguments = $true)]
    [string[]]$Path,

    # The accepted baseline. Omit to use the first -Path entry.
    [string]$Baseline = "",

    # Machine-readable comparison (ferrous.soak-compare v1).
    [string]$OutJson = "",

    # Markdown report. -Embedded omits the H1 so the caller can prepend its own header.
    [string]$Markdown = "",

    # The percentage half of the regression rule.
    [ValidateRange(0.1, 1000)][double]$WorsenPct = 10,

    # Do not print the console tables. The files are still written.
    [switch]$Quiet,

    # Omit the H1 and start at "### Summary" (for appending to soak.md).
    [switch]$Embedded
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# -Path accepts `-Path a.json,b.json` (one comma-separated argument, the -File shape) and the
# positional form `soak-compare.ps1 baseline.json run-1.json run-2.json`. Split and trim so both
# work. Separate arguments after a named `-Path` are not a PowerShell binding shape; use the comma
# form or the positional form.
$expandedPaths = [System.Collections.Generic.List[string]]::new()
foreach ($entry in $Path) {
    foreach ($part in ([string]$entry).Split(',')) {
        $trimmed = $part.Trim()
        if ($trimmed) { $expandedPaths.Add($trimmed) }
    }
}
$Path = $expandedPaths.ToArray()

function Write-Out([string]$Text = "") {
    if (-not $Quiet) { Write-Host $Text }
}

function Get-FullPath([string]$Value) {
    if ([System.IO.Path]::IsPathRooted($Value)) {
        return [System.IO.Path]::GetFullPath($Value)
    }
    return [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $Value))
}

function Format-Value($Value) {
    if ($null -eq $Value) { return "UNMEASURED" }
    if ($Value -is [bool]) { return $(if ($Value) { "true" } else { "false" }) }
    if ($Value -is [string]) {
        if ($Value.Length -eq 0) { return "(empty)" }
        return $Value
    }
    $number = 0.0
    if ([double]::TryParse([string]$Value, [Globalization.NumberStyles]::Float, $inv, [ref]$number)) {
        if ([double]::IsInfinity($number)) { return $(if ($number -gt 0) { "inf" } else { "-inf" }) }
        if ([Math]::Abs($number - [Math]::Round($number)) -lt 1e-9) {
            return [string]([long][Math]::Round($number))
        }
        return ("{0:F2}" -f $number)
    }
    return [string]$Value
}

function Format-Delta($Value) {
    if ($null -eq $Value) { return "" }
    if ($Value -is [string]) { return $Value }
    $number = [double]$Value
    if ([Math]::Abs($number) -lt 1e-9) { return "0" }
    $sign = if ($number -gt 0) { "+" } else { "" }
    if ([Math]::Abs($number - [Math]::Round($number)) -lt 1e-9) {
        return $sign + [string]([long][Math]::Round($number))
    }
    return $sign + ("{0:F2}" -f $number)
}

function Format-Timestamp($Value) {
    if ($null -eq $Value) { return "UNMEASURED" }
    if ($Value -is [datetime]) { return $Value.ToUniversalTime().ToString("o") }
    return [string]$Value
}

function Get-NestedValue($Object, [string]$PathText) {
    $current = $Object
    foreach ($part in $PathText.Split(".")) {
        if ($null -eq $current) { return $null }
        if ($current -is [System.Collections.IDictionary]) {
            if (-not $current.Contains($part)) { return $null }
            $current = $current[$part]
        } else {
            $property = $current.PSObject.Properties[$part]
            if ($null -eq $property) { return $null }
            $current = $property.Value
        }
    }
    return $current
}

function Read-SoakDoc([string]$PathText) {
    $full = Get-FullPath $PathText
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
        throw "missing soak document: $full"
    }
    $text = [System.IO.File]::ReadAllText($full)
    $doc = $null
    try {
        $doc = $text | ConvertFrom-Json -ErrorAction Stop
    } catch {
        throw "not JSON: $full ($($_.Exception.Message))"
    }
    if ($null -eq $doc) { throw "empty document: $full" }
    if ([string]$doc.schema -ne "ferrous.soak") {
        throw "not a ferrous.soak document (schema '$($doc.schema)'): $full"
    }
    if ([int]$doc.version -ne 1) {
        throw "unsupported ferrous.soak version '$($doc.version)' (want 1): $full"
    }
    return $doc
}

function Get-GateMap($Doc) {
    $map = @{}
    foreach ($gate in @($Doc.gates)) {
        if ($null -eq $gate) { continue }
        $name = [string]$gate.name
        if ($name) { $map[$name] = $gate }
    }
    return $map
}

function Get-CurveSummary($Doc) {
    $maxWorkingSet = $null
    $avgWorkingSet = $null
    $maxThreads = $null
    $maxHandles = $null
    $curve = @($Doc.curve | Where-Object { $null -ne $_ })
    if ($curve.Count -eq 0) {
        return [pscustomobject]@{
            MaxWorkingSetMb = $null; AvgWorkingSetMb = $null
            MaxThreads = $null; MaxHandles = $null; Buckets = 0
        }
    }
    $wsMax = @($curve | ForEach-Object { $_.workingSetMaxMb } |
        Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($wsMax.Count -gt 0) { $maxWorkingSet = ($wsMax | Measure-Object -Maximum).Maximum }

    $weighted = 0.0
    $weight = 0.0
    foreach ($bucket in $curve) {
        $avg = $bucket.workingSetAvgMb
        $samples = $bucket.samples
        if ($null -ne $avg -and $null -ne $samples -and [int]$samples -gt 0) {
            $weighted += [double]$avg * [int]$samples
            $weight += [int]$samples
        }
    }
    if ($weight -gt 0) { $avgWorkingSet = $weighted / $weight }

    $threads = @($curve | ForEach-Object { $_.threads } |
        Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($threads.Count -gt 0) { $maxThreads = ($threads | Measure-Object -Maximum).Maximum }

    $handles = @($curve | ForEach-Object { $_.handles } |
        Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($handles.Count -gt 0) { $maxHandles = ($handles | Measure-Object -Maximum).Maximum }

    return [pscustomobject]@{
        MaxWorkingSetMb = $maxWorkingSet
        AvgWorkingSetMb = $avgWorkingSet
        MaxThreads      = $maxThreads
        MaxHandles      = $maxHandles
        Buckets         = $curve.Count
    }
}

# The metric catalogue. Section is where the row appears; Direction is lower/higher/count/info.
# FloorAbs is the per-metric noise floor in the metric's own unit. The percentage test is the
# global -WorsenPct (10 %). A floor of 0 on a count means any increase is a regression.
$script:Rules = @(
    [pscustomobject]@{ Section = "Health"; Key = "workingSetFinalMb"; Label = "Working set, final (MB)"; Direction = "lower"; FloorAbs = 10; Note = "process WorkingSet64 at the end; the gate is growth, this is the level" }
    [pscustomobject]@{ Section = "Health"; Key = "workingSetGrowthPct"; Label = "Working set growth (%)"; Direction = "lower"; FloorAbs = 2; Note = "gate is < 10 %; the floor is 2 percentage points" }
    [pscustomobject]@{ Section = "Health"; Key = "threadFinal"; Label = "Threads, final"; Direction = "lower"; FloorAbs = 2; Note = "gate is growth < 20; this is the level" }
    [pscustomobject]@{ Section = "Health"; Key = "threadGrowth"; Label = "Thread growth"; Direction = "lower"; FloorAbs = 1; Note = "final minus the 10-minute baseline" }
    [pscustomobject]@{ Section = "Health"; Key = "handleFinal"; Label = "Handles, final"; Direction = "lower"; FloorAbs = 25; Note = "gate is growth < 500; this is the level" }
    [pscustomobject]@{ Section = "Health"; Key = "handleGrowth"; Label = "Handle growth"; Direction = "lower"; FloorAbs = 25; Note = "final minus the 10-minute baseline" }
    [pscustomobject]@{ Section = "Health"; Key = "maxCycleGapSec"; Label = "Max cycle gap (s)"; Direction = "lower"; FloorAbs = 2; Note = "gate is <= 2 x CycleSeconds" }
    [pscustomobject]@{ Section = "Health"; Key = "maxWindowHungSec"; Label = "Max window hung (s)"; Direction = "lower"; FloorAbs = 1; Note = "gate is <= 10 s" }
    [pscustomobject]@{ Section = "Health"; Key = "previewFpsLast"; Label = "Preview fps, last"; Direction = "higher"; FloorAbs = 2; Note = "shared-preview stats; informational for the gate, health for the session" }
    [pscustomobject]@{ Section = "Health"; Key = "engineFpsLast"; Label = "Engine fps, last"; Direction = "higher"; FloorAbs = 2; Note = "last engine perf window" }
    [pscustomobject]@{ Section = "Health"; Key = "recordingDurationWorstPct"; Label = "Recording duration worst (%)"; Direction = "lower"; FloorAbs = 1; Note = "gate is <= 5 %; the floor is 1 percentage point" }
    [pscustomobject]@{ Section = "Health"; Key = "acquireSyncTimeouts"; Label = "AcquireSync timeouts"; Direction = "count"; FloorAbs = 0; Note = "gate is 0; any increase is a regression" }
    [pscustomobject]@{ Section = "Health"; Key = "engineSharedStalls"; Label = "Engine shared stalled lines"; Direction = "count"; FloorAbs = 0; Note = "gate is 0; any increase is a regression" }
    [pscustomobject]@{ Section = "Health"; Key = "gpuDeviceLosses"; Label = "GPU device losses"; Direction = "count"; FloorAbs = 0; Note = "gate is 0; any increase is a regression" }
    [pscustomobject]@{ Section = "Health"; Key = "ffiQueueOverflows"; Label = "FFI event-queue overflows"; Direction = "count"; FloorAbs = 0; Note = "any increase is a regression" }
    [pscustomobject]@{ Section = "Health"; Key = "remoteFailures"; Label = "Remote request failures"; Direction = "count"; FloorAbs = 0; Note = "any increase is a regression" }
    [pscustomobject]@{ Section = "Health"; Key = "remoteDisconnects"; Label = "Remote reconnects"; Direction = "count"; FloorAbs = 0; Note = "any increase is a regression" }

    [pscustomobject]@{ Section = "Derived"; Key = "engineMissedPerMinute"; Label = "Engine missed frames / min"; Direction = "lower"; FloorAbs = 1; Note = "engineMissedTotal / wall minutes; normalises different run lengths" }
    [pscustomobject]@{ Section = "Derived"; Key = "curveMaxWorkingSetMb"; Label = "Curve max working set (MB)"; Direction = "lower"; FloorAbs = 15; Note = "max of the 10-minute bucket maxima" }
    [pscustomobject]@{ Section = "Derived"; Key = "curveAvgWorkingSetMb"; Label = "Curve avg working set (MB)"; Direction = "lower"; FloorAbs = 10; Note = "sample-weighted average of the bucket averages" }
    [pscustomobject]@{ Section = "Derived"; Key = "curveMaxThreads"; Label = "Curve max threads"; Direction = "lower"; FloorAbs = 3; Note = "max bucket average" }
    [pscustomobject]@{ Section = "Derived"; Key = "curveMaxHandles"; Label = "Curve max handles"; Direction = "lower"; FloorAbs = 30; Note = "max bucket average" }

    [pscustomobject]@{ Section = "Info"; Key = "wallSeconds"; Label = "Wall seconds"; Direction = "info"; FloorAbs = $null; Note = "runtime; not a health metric" }
    [pscustomobject]@{ Section = "Info"; Key = "cycles"; Label = "Cycles"; Direction = "info"; FloorAbs = $null; Note = "runtime; not a health metric" }
    [pscustomobject]@{ Section = "Info"; Key = "recordCycles"; Label = "Record cycles"; Direction = "info"; FloorAbs = $null; Note = "runtime; not a health metric" }
    [pscustomobject]@{ Section = "Info"; Key = "sceneSwitches"; Label = "Scene switches"; Direction = "info"; FloorAbs = $null; Note = "driven count" }
    [pscustomobject]@{ Section = "Info"; Key = "sourceToggles"; Label = "Source toggles"; Direction = "info"; FloorAbs = $null; Note = "driven count" }
    [pscustomobject]@{ Section = "Info"; Key = "remoteRequests"; Label = "Remote requests"; Direction = "info"; FloorAbs = $null; Note = "driven count" }
    [pscustomobject]@{ Section = "Info"; Key = "previewFramesLast"; Label = "Shared-preview frames, last"; Direction = "info"; FloorAbs = $null; Note = "cumulative; depends on the ring generation" }
    [pscustomobject]@{ Section = "Info"; Key = "engineMissedTotal"; Label = "Engine missed frames, total"; Direction = "info"; FloorAbs = $null; Note = "runtime-dependent; see Engine missed / min" }
    [pscustomobject]@{ Section = "Info"; Key = "renderSkippedLast"; Label = "Remote render skipped, last"; Direction = "info"; FloorAbs = $null; Note = "cumulative remote counter; runtime-dependent" }
    [pscustomobject]@{ Section = "Info"; Key = "layoutSaves"; Label = "UI-thread layout saves"; Direction = "info"; FloorAbs = $null; Note = "depends on layout changes; not judged" }
    [pscustomobject]@{ Section = "Info"; Key = "transitionWindows"; Label = "Transition perf windows"; Direction = "info"; FloorAbs = $null; Note = "depends on scene switches; not judged" }
    [pscustomobject]@{ Section = "Info"; Key = "recordingFiles"; Label = "Recording files"; Direction = "info"; FloorAbs = $null; Note = "the recording gate is authoritative" }
    [pscustomobject]@{ Section = "Info"; Key = "recordingExpectedFiles"; Label = "Recording files expected"; Direction = "info"; FloorAbs = $null; Note = "the recording gate is authoritative" }
    [pscustomobject]@{ Section = "Info"; Key = "recordingStreamOk"; Label = "Recording streams OK"; Direction = "info"; FloorAbs = $null; Note = "the recording gate is authoritative" }
    [pscustomobject]@{ Section = "Info"; Key = "streamDurationSec"; Label = "Stream duration (s)"; Direction = "info"; FloorAbs = $null; Note = "only with -StreamPreset loopback" }
    [pscustomobject]@{ Section = "Info"; Key = "streamStreams"; Label = "Stream streams"; Direction = "info"; FloorAbs = $null; Note = "only with -StreamPreset loopback" }
    [pscustomobject]@{ Section = "Info"; Key = "workingSetBaselineMb"; Label = "Working set, 10-min baseline (MB)"; Direction = "info"; FloorAbs = $null; Note = "the level at 10 minutes; growth is the gate" }
    [pscustomobject]@{ Section = "Info"; Key = "threadBaseline"; Label = "Threads, 10-min baseline"; Direction = "info"; FloorAbs = $null; Note = "the level at 10 minutes; growth is the gate" }
    [pscustomobject]@{ Section = "Info"; Key = "handleBaseline"; Label = "Handles, 10-min baseline"; Direction = "info"; FloorAbs = $null; Note = "the level at 10 minutes; growth is the gate" }
    [pscustomobject]@{ Section = "Info"; Key = "maxCycleGapAtCycle"; Label = "Max cycle gap at cycle"; Direction = "info"; FloorAbs = $null; Note = "which cycle; the gap value is the health metric" }
    [pscustomobject]@{ Section = "Info"; Key = "previewPathLast"; Label = "Preview path, last"; Direction = "info"; FloorAbs = $null; Note = "engine shared texture vs fallback" }
)

$script:PreferredGates = @(
    "app alive at end",
    "app exited by the script",
    "no orphan ferrous_qt",
    "no wedge (cycle gap)",
    "no wedge (window hung)",
    "working set growth",
    "thread growth",
    "handle growth",
    "no AcquireSync timeout",
    "no engine shared stalled",
    "no GPU device loss",
    "recording files",
    "recording duration",
    "recording stream count",
    "stream received (loopback)",
    "scene switching drove the shell",
    "source toggles drove the shell",
    "SetCurrentSceneTransition (remote)"
)

function Get-Values($Doc) {
    $values = @{}
    foreach ($rule in $script:Rules) {
        if ($rule.Section -eq "Derived") { continue }
        $values[$rule.Key] = Get-NestedValue $Doc ("numbers." + $rule.Key)
    }

    $wall = Get-NestedValue $Doc "numbers.wallSeconds"
    $missed = Get-NestedValue $Doc "numbers.engineMissedTotal"
    $values["engineMissedPerMinute"] = $null
    if ($null -ne $wall -and $null -ne $missed -and [double]$wall -gt 0) {
        $values["engineMissedPerMinute"] = [Math]::Round([double]$missed / ([double]$wall / 60.0), 3)
    }

    $curve = Get-CurveSummary $Doc
    $values["curveMaxWorkingSetMb"] = $curve.MaxWorkingSetMb
    $values["curveAvgWorkingSetMb"] = $curve.AvgWorkingSetMb
    $values["curveMaxThreads"] = $curve.MaxThreads
    $values["curveMaxHandles"] = $curve.MaxHandles
    return $values
}

function Get-WorstVerdict([string[]]$Verdicts) {
    $rank = @{ "REGRESSED" = 5; "WORSE" = 4; "UNMEASURED" = 3; "SAME" = 2; "BETTER" = 1 }
    $worst = "SAME"
    $worstRank = 0
    foreach ($verdict in $Verdicts) {
        if (-not $rank.ContainsKey($verdict)) { continue }
        if ($rank[$verdict] -gt $worstRank) {
            $worst = $verdict
            $worstRank = $rank[$verdict]
        }
    }
    return $worst
}

function Get-OverallVerdict([string[]]$Verdicts) {
    # REGRESSED > WORSE > UNMEASURED > BETTER > SAME. SAME rows do not drown out a real improvement;
    # a missing measured row still makes the verdict incomplete.
    if ($Verdicts -contains "REGRESSED") { return "REGRESSED" }
    if ($Verdicts -contains "WORSE") { return "WORSE" }
    if ($Verdicts -contains "UNMEASURED") { return "UNMEASURED" }
    if ($Verdicts -contains "BETTER") { return "BETTER" }
    return "SAME"
}

function Compare-Gate($BaselineGate, $CandidateGate) {
    if ($null -eq $BaselineGate -or $null -eq $CandidateGate) {
        return [pscustomobject]@{ Verdict = "UNMEASURED"; Note = "gate missing from one document" }
    }
    $baseStatus = [string]$BaselineGate.status
    $candStatus = [string]$CandidateGate.status
    if ($candStatus -eq "FAIL" -and $baseStatus -ne "FAIL") {
        return [pscustomobject]@{ Verdict = "REGRESSED"; Note = "was $baseStatus, now FAIL" }
    }
    if ($candStatus -eq "PASS" -and $baseStatus -eq "FAIL") {
        return [pscustomobject]@{ Verdict = "BETTER"; Note = "was FAIL, now PASS" }
    }
    # A gate that is UNMEASURED/N/A on both sides is a fact about the build (e.g. the Qt host
    # refuses SetCurrentSceneTransition), not a lost measurement. Treat it as SAME so one
    # by-design UNMEASURED gate cannot poison every comparison. A one-sided gap is still
    # UNMEASURED (coverage was lost).
    if (($baseStatus -eq "UNMEASURED" -or $baseStatus -eq "N/A") -and
        ($candStatus -eq "UNMEASURED" -or $candStatus -eq "N/A")) {
        return [pscustomobject]@{ Verdict = "SAME"; Note = "both sides $baseStatus (informational)" }
    }
    if ($baseStatus -eq "UNMEASURED" -or $baseStatus -eq "N/A") {
        return [pscustomobject]@{ Verdict = "UNMEASURED"; Note = "baseline had no verdict ($baseStatus); candidate is $candStatus" }
    }
    if ($candStatus -eq "UNMEASURED" -or $candStatus -eq "N/A") {
        return [pscustomobject]@{ Verdict = "UNMEASURED"; Note = "candidate has no verdict ($candStatus); baseline was $baseStatus" }
    }
    if ($candStatus -eq $baseStatus) {
        return [pscustomobject]@{ Verdict = "SAME"; Note = "" }
    }
    return [pscustomobject]@{ Verdict = "SAME"; Note = "status changed $baseStatus -> $candStatus (not a failure/pass flip)" }
}

function Compare-Metric($BaselineValue, $CandidateValue, $Rule) {
    if ($null -eq $BaselineValue -or $null -eq $CandidateValue) {
        return [pscustomobject]@{
            Verdict = "UNMEASURED"; Delta = ""; DeltaPct = $null
            Note = "missing/null in one document; never treated as zero"
        }
    }

    $baseText = [string]$BaselineValue
    $candText = [string]$CandidateValue
    $baseIsNumber = $BaselineValue -isnot [bool] -and $BaselineValue -isnot [string]
    $candIsNumber = $CandidateValue -isnot [bool] -and $CandidateValue -isnot [string]

    if ($Rule.Direction -eq "info" -or -not $baseIsNumber -or -not $candIsNumber) {
        $same = ($baseText -eq $candText)
        return [pscustomobject]@{
            Verdict = "SAME"
            Delta = $(if ($same) { "" } else { "$(Format-Value $BaselineValue) -> $(Format-Value $CandidateValue)" })
            DeltaPct = $null
            Note = $(if ($same) { "informational" } else { "informational; value changed" })
        }
    }

    $base = [double]$BaselineValue
    $cand = [double]$CandidateValue
    $delta = $cand - $base
    $pct = $null
    if ([Math]::Abs($base) -gt 1e-9) {
        $pct = [Math]::Round($delta / [Math]::Abs($base) * 100.0, 2)
    }
    $magnitudePct = if ($null -ne $pct) { [Math]::Abs($pct) } else { [double]::PositiveInfinity }

    if ($Rule.Direction -eq "count") {
        if ($cand -gt $base) {
            return [pscustomobject]@{ Verdict = "REGRESSED"; Delta = Format-Delta $delta; DeltaPct = $pct; Note = "count increased (floor 0)" }
        }
        if ($cand -lt $base) {
            return [pscustomobject]@{ Verdict = "BETTER"; Delta = Format-Delta $delta; DeltaPct = $pct; Note = "count decreased" }
        }
        return [pscustomobject]@{ Verdict = "SAME"; Delta = "0"; DeltaPct = 0; Note = "" }
    }

    $worsened = if ($Rule.Direction -eq "lower") { $delta } else { -$delta }
    $improved = -$worsened
    $worsenedPct = if ($worsened -gt 0) { $magnitudePct } else { 0.0 }
    $improvedPct = if ($improved -gt 0) { $magnitudePct } else { 0.0 }

    $regressed = ($worsened -gt $Rule.FloorAbs) -and ($worsenedPct -gt $WorsenPct)
    if ($regressed) {
        return [pscustomobject]@{
            Verdict = "REGRESSED"; Delta = Format-Delta $delta; DeltaPct = $pct
            Note = ("worsened by {0} (> floor {1}) and {2}% (> {3}%)" -f
                (Format-Delta $worsened), (Format-Value $Rule.FloorAbs), (Format-Value $worsenedPct), (Format-Value $WorsenPct))
        }
    }
    $worse = ($worsened -gt 0) -and (($worsened -gt $Rule.FloorAbs) -or ($worsenedPct -gt $WorsenPct))
    if ($worse) {
        return [pscustomobject]@{
            Verdict = "WORSE"; Delta = Format-Delta $delta; DeltaPct = $pct
            Note = ("worsened by {0}; floor {1}, {2}% vs {3}% (one threshold crossed)" -f
                (Format-Delta $worsened), (Format-Value $Rule.FloorAbs), (Format-Value $worsenedPct), (Format-Value $WorsenPct))
        }
    }
    $better = ($improved -gt $Rule.FloorAbs) -and ($improvedPct -gt $WorsenPct)
    if ($better) {
        return [pscustomobject]@{
            Verdict = "BETTER"; Delta = Format-Delta $delta; DeltaPct = $pct
            Note = ("improved by {0} (> floor {1}) and {2}% (> {3}%)" -f
                (Format-Delta $improved), (Format-Value $Rule.FloorAbs), (Format-Value $improvedPct), (Format-Value $WorsenPct))
        }
    }
    return [pscustomobject]@{ Verdict = "SAME"; Delta = Format-Delta $delta; DeltaPct = $pct; Note = "within the floor and the percentage rule" }
}

# --- Inputs ----------------------------------------------------------------

$baselinePath = ""
$candidatePaths = [System.Collections.Generic.List[string]]::new()
if ($Baseline) {
    $baselinePath = Get-FullPath $Baseline
    foreach ($item in $Path) {
        $full = Get-FullPath $item
        if ($full -ne $baselinePath) { $candidatePaths.Add($full) }
    }
} else {
    if ($Path.Count -lt 2) {
        Write-Host "usage: soak-compare.ps1 [-Baseline <soak.json>] <soak.json> [<soak.json> ...]" -ForegroundColor Red
        Write-Host "Without -Baseline the first path is the baseline; at least two documents are required." -ForegroundColor Red
        exit 4
    }
    $baselinePath = Get-FullPath $Path[0]
    for ($i = 1; $i -lt $Path.Count; $i++) { $candidatePaths.Add((Get-FullPath $Path[$i])) }
}
if ($candidatePaths.Count -lt 1) {
    Write-Host "no candidate runs after the baseline" -ForegroundColor Red
    exit 4
}

try {
    $baselineDoc = Read-SoakDoc $baselinePath
    $candidateDocs = @()
    foreach ($candidatePath in $candidatePaths) { $candidateDocs += Read-SoakDoc $candidatePath }
} catch {
    Write-Host $_.Exception.Message -ForegroundColor Red
    exit 4
}

# --- Build rows ------------------------------------------------------------

$baselineGates = Get-GateMap $baselineDoc
$candidateGates = @(foreach ($doc in $candidateDocs) { Get-GateMap $doc })
$baselineValues = Get-Values $baselineDoc
$candidateValues = @(foreach ($doc in $candidateDocs) { Get-Values $doc })

$gateNames = [System.Collections.Generic.List[string]]::new()
foreach ($name in $script:PreferredGates) { $gateNames.Add($name) }
$allGateNames = @($baselineGates.Keys)
foreach ($map in $candidateGates) { $allGateNames += @($map.Keys) }
foreach ($name in @($allGateNames | Sort-Object -Unique)) {
    if (-not $gateNames.Contains($name)) { $gateNames.Add($name) }
}

$rows = [System.Collections.Generic.List[object]]::new()

foreach ($name in $gateNames) {
    $baseGate = $baselineGates[$name]
    $runCells = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $candidateDocs.Count; $i++) {
        $candGate = $candidateGates[$i][$name]
        $cmp = Compare-Gate $baseGate $candGate
        $runCells.Add([pscustomobject]@{
                Run      = $i + 1
                Value    = if ($candGate) { [string]$candGate.status } else { $null }
                Status   = if ($candGate) { [string]$candGate.status } else { $null }
                Measured = if ($candGate) { [string]$candGate.measured } else { $null }
                Delta    = if ($baseGate -and $candGate) { "$([string]$baseGate.status) -> $([string]$candGate.status)" } else { "" }
                DeltaPct = $null
                Verdict  = $cmp.Verdict
                Note     = $cmp.Note
            })
    }
    $worst = Get-WorstVerdict @($runCells | ForEach-Object { $_.Verdict })
    $worstRun = $null
    foreach ($cell in $runCells) {
        if ($cell.Verdict -eq $worst) { $worstRun = $cell.Run; break }
    }
    $rows.Add([pscustomobject]@{
            Section   = "Gates"
            Key       = $name
            Label     = $name
            Kind      = "gate"
            Direction = "status"
            FloorAbs  = $null
            Baseline  = [pscustomobject]@{
                Value    = if ($baseGate) { [string]$baseGate.status } else { $null }
                Status   = if ($baseGate) { [string]$baseGate.status } else { $null }
                Measured = if ($baseGate) { [string]$baseGate.measured } else { $null }
            }
            Runs      = $runCells
            Verdict   = $worst
            WorstRun  = $worstRun
        })
}

foreach ($rule in $script:Rules) {
    $baseValue = $baselineValues[$rule.Key]
    $runCells = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $candidateDocs.Count; $i++) {
        $candValue = $candidateValues[$i][$rule.Key]
        $cmp = Compare-Metric $baseValue $candValue $rule
        $runCells.Add([pscustomobject]@{
                Run      = $i + 1
                Value    = $candValue
                Status   = $null
                Measured = $null
                Delta    = $cmp.Delta
                DeltaPct = $cmp.DeltaPct
                Verdict  = $cmp.Verdict
                Note     = $cmp.Note
            })
    }
    $worst = Get-WorstVerdict @($runCells | ForEach-Object { $_.Verdict })
    $worstRun = $null
    foreach ($cell in $runCells) {
        if ($cell.Verdict -eq $worst) { $worstRun = $cell.Run; break }
    }
    $rows.Add([pscustomobject]@{
            Section   = $rule.Section
            Key       = $rule.Key
            Label     = $rule.Label
            Kind      = $(if ($rule.Direction -eq "info") { "info" } else { "metric" })
            Direction = $rule.Direction
            FloorAbs  = $rule.FloorAbs
            Baseline  = [pscustomobject]@{
                Value    = $baseValue
                Status   = $null
                Measured = $null
            }
            Runs      = $runCells
            Verdict   = $worst
            WorstRun  = $worstRun
        })
}

# --- Comparability ---------------------------------------------------------

$comparabilityRules = @(
    [pscustomobject]@{ Key = "run.requestedMinutes"; Label = "Requested minutes" }
    [pscustomobject]@{ Key = "run.warmupSeconds"; Label = "Warm-up seconds" }
    [pscustomobject]@{ Key = "run.cycleSeconds"; Label = "Cycle seconds" }
    [pscustomobject]@{ Key = "run.recordSeconds"; Label = "Record seconds" }
    [pscustomobject]@{ Key = "run.recordEveryCycles"; Label = "Record every N cycles" }
    [pscustomobject]@{ Key = "run.recordVia"; Label = "Record via" }
    [pscustomobject]@{ Key = "run.streamPreset"; Label = "Stream preset" }
    [pscustomobject]@{ Key = "run.verticalRecord"; Label = "Vertical recording" }
    [pscustomobject]@{ Key = "run.studioMode"; Label = "Studio mode" }
    [pscustomobject]@{ Key = "exeSha256Prefix"; Label = "Exe sha256 prefix" }
    [pscustomobject]@{ Key = "thresholds.maxCycleGapSec"; Label = "Threshold: max cycle gap" }
    [pscustomobject]@{ Key = "thresholds.maxWindowHungSec"; Label = "Threshold: window hung" }
    [pscustomobject]@{ Key = "thresholds.maxWorkingSetGrowthPct"; Label = "Threshold: working set growth" }
    [pscustomobject]@{ Key = "thresholds.maxThreadGrowth"; Label = "Threshold: thread growth" }
    [pscustomobject]@{ Key = "thresholds.maxHandleGrowth"; Label = "Threshold: handle growth" }
    [pscustomobject]@{ Key = "thresholds.maxRecordDurationDeviationPct"; Label = "Threshold: record duration" }
    [pscustomobject]@{ Key = "thresholds.startupWindowSec"; Label = "Threshold: startup window" }
)

$comparability = [System.Collections.Generic.List[object]]::new()
foreach ($setting in $comparabilityRules) {
    $base = Get-NestedValue $baselineDoc $setting.Key
    $cells = @()
    $differs = $false
    foreach ($doc in $candidateDocs) {
        $cand = Get-NestedValue $doc $setting.Key
        if ([string]$base -ne [string]$cand) { $differs = $true }
        $cells += [pscustomobject]@{ Value = $cand }
    }
    $comparability.Add([pscustomobject]@{
            Key       = $setting.Key
            Label     = $setting.Label
            Baseline  = $base
            Runs      = $cells
            Differs   = $differs
        })
}

# --- Summary ---------------------------------------------------------------

# The checked-in tools/soak-baseline.json is an empty shape (measured=false). Comparing against it
# is a schema check, not a verdict: force every row UNMEASURED instead of letting a candidate FAIL
# read as a regression against "no measurement".
$baselineIsTemplate = $false
$measuredProperty = $baselineDoc.PSObject.Properties["measured"]
if ($null -ne $measuredProperty -and $measuredProperty.Value -eq $false) {
    $baselineIsTemplate = $true
    foreach ($row in $rows) {
        foreach ($cell in $row.Runs) {
            $cell.Verdict = "UNMEASURED"
            $cell.Note = "baseline is the empty template (measured=false); no comparison"
        }
        $row.Verdict = "UNMEASURED"
        $row.WorstRun = $null
    }
}

$summaryRows = @($rows | Where-Object { $_.Section -ne "Info" })
$runSummaries = [System.Collections.Generic.List[object]]::new()
for ($i = 0; $i -lt $candidateDocs.Count; $i++) {
    $counts = @{ "REGRESSED" = 0; "WORSE" = 0; "UNMEASURED" = 0; "SAME" = 0; "BETTER" = 0 }
    foreach ($row in $summaryRows) {
        $verdict = $row.Runs[$i].Verdict
        if ($counts.ContainsKey($verdict)) { $counts[$verdict]++ }
    }
    $overall = Get-OverallVerdict @($summaryRows | ForEach-Object { $_.Runs[$i].Verdict })
    $runSummaries.Add([pscustomobject]@{
            Run        = $i + 1
            Path       = $candidatePaths[$i]
            Verdict    = $overall
            CapturedAt = [string]$candidateDocs[$i].capturedAt
            ExePart    = [string]$candidateDocs[$i].exeSha256Prefix
            Regressed  = $counts["REGRESSED"]
            Worse      = $counts["WORSE"]
            Unmeasured = $counts["UNMEASURED"]
            Better     = $counts["BETTER"]
            Same       = $counts["SAME"]
        })
}
$combined = Get-WorstVerdict @($runSummaries | ForEach-Object { $_.Verdict })
$exitCode = switch ($combined) {
    "REGRESSED" { 2 }
    "WORSE" { 1 }
    "UNMEASURED" { 3 }
    default { 0 }
}

# --- Console ---------------------------------------------------------------

function Get-RunCellText($Cell) {
    if ($null -eq $Cell) { return "UNMEASURED" }
    if ($Cell.Status) {
        $text = [string]$Cell.Status
        if ($Cell.Measured) { $text += " ($($Cell.Measured))" }
        return $text
    }
    $text = Format-Value $Cell.Value
    if ($Cell.Delta) {
        $text += " ($($Cell.Delta)"
        if ($null -ne $Cell.DeltaPct) { $text += ", $($Cell.DeltaPct)%" }
        $text += ")"
    }
    return $text
}

function Write-RowTable([string]$Section) {
    $sectionRows = @($rows | Where-Object { $_.Section -eq $Section })
    if ($sectionRows.Count -eq 0) { return }
    Write-Out ""
    Write-Out ("== {0} ==" -f $Section)
    if ($Section -eq "Info") {
        Write-Out "informational rows are shown for completeness; nulls here are not counted in the verdict."
    }
    $table = @()
    foreach ($row in $sectionRows) {
        $object = [ordered]@{ Metric = $row.Label; Baseline = Format-Value $row.Baseline.Value }
        if ($row.Kind -eq "gate") {
            $object["Baseline"] = if ($row.Baseline.Value) { [string]$row.Baseline.Value } else { "UNMEASURED" }
        }
        for ($i = 0; $i -lt $runSummaries.Count; $i++) {
            $object["Run $($i + 1)"] = Get-RunCellText $row.Runs[$i]
        }
        $object["Verdict"] = $row.Verdict
        if ($null -ne $row.WorstRun -and $row.Verdict -ne "SAME" -and $row.Verdict -ne "BETTER") {
            $object["Worst"] = "run $($row.WorstRun)"
        } else {
            $object["Worst"] = ""
        }
        $table += [pscustomobject]$object
    }
    $table | Format-Table -AutoSize | Out-String -Width 4096 | ForEach-Object { Write-Out $_.TrimEnd() }
}

if (-not $Quiet) {
    Write-Out "Ferrous soak comparison"
    Write-Out ("baseline: {0}  verdict {1}  captured {2}" -f
        $baselinePath, (Format-Value $baselineDoc.verdict), (Format-Timestamp $baselineDoc.capturedAt))
    Write-Out ("rule: REGRESSED when a gate was not FAIL and is now FAIL, or a metric worsens by more than both its per-metric floor and {0}%." -f $WorsenPct)
    if ($baselineIsTemplate) {
        Write-Out "note: baseline measured=false (empty template); every row is UNMEASURED. Use an accepted run as the baseline."
    }
    Write-Out ""

    $summaryTable = @()
    foreach ($summary in $runSummaries) {
        $summaryTable += [pscustomobject]@{
            Run        = $summary.Run
            Path       = (Split-Path -Leaf $summary.Path)
            Verdict    = $summary.Verdict
            Regressed  = $summary.Regressed
            Worse      = $summary.Worse
            Unmeasured = $summary.Unmeasured
            Better     = $summary.Better
            Same       = $summary.Same
        }
    }
    $summaryTable | Format-Table -AutoSize | Out-String -Width 4096 | ForEach-Object { Write-Out $_.TrimEnd() }

    $diffSettings = if ($baselineIsTemplate) { @() } else { @($comparability | Where-Object { $_.Differs }) }
    if ($diffSettings.Count -gt 0) {
        Write-Out ""
        Write-Out "== Comparability: settings differ =="
        $compTable = @()
        foreach ($item in $diffSettings) {
            $object = [ordered]@{ Setting = $item.Label; Baseline = Format-Value $item.Baseline }
            for ($i = 0; $i -lt $item.Runs.Count; $i++) {
                $object["Run $($i + 1)"] = Format-Value $item.Runs[$i].Value
            }
            $compTable += [pscustomobject]$object
        }
        $compTable | Format-Table -AutoSize | Out-String -Width 4096 | ForEach-Object { Write-Out $_.TrimEnd() }
        Write-Out "note: settings differ, so the health deltas are not a controlled experiment."
    }

    foreach ($section in @("Gates", "Health", "Derived", "Info")) { Write-RowTable $section }

    Write-Out ""
    Write-Out "== Regression rules (per-metric floors) =="
    $ruleTable = @()
    foreach ($rule in $script:Rules) {
        $ruleText = switch ($rule.Direction) {
            "count" { "any increase" }
            "info" { "informational; no verdict" }
            default { "worsening > floor and > $WorsenPct%" }
        }
        $ruleTable += [pscustomobject]@{
            Metric    = $rule.Label
            Direction = $rule.Direction
            FloorAbs  = if ($null -eq $rule.FloorAbs) { "-" } else { Format-Value $rule.FloorAbs }
            WorsenPct = if ($rule.Direction -eq "info" -or $rule.Direction -eq "count") { "-" } else { "$WorsenPct%" }
            Rule      = $ruleText
        }
    }
    $ruleTable | Format-Table -AutoSize | Out-String -Width 4096 | ForEach-Object { Write-Out $_.TrimEnd() }

    Write-Out ""
    Write-Out ("OVERALL: {0}  (exit {1})" -f $combined, $exitCode)
    if ($combined -eq "REGRESSED") {
        $first = @($rows | Where-Object { $_.Verdict -eq "REGRESSED" } | Select-Object -First 3)
        foreach ($row in $first) {
            Write-Out ("  regression: {0} (run {1}) {2}" -f $row.Label, $row.WorstRun, $row.Runs[$row.WorstRun - 1].Note)
        }
    }
}

# --- JSON ------------------------------------------------------------------

$jsonDoc = [ordered]@{
    schema        = "ferrous.soak-compare"
    version       = 1
    generatedAt   = (Get-Date).ToString("o")
    baseline      = [ordered]@{
        path       = $baselinePath
        verdict    = $baselineDoc.verdict
        capturedAt = $baselineDoc.capturedAt
        exeSha256Prefix = $baselineDoc.exeSha256Prefix
        measured   = $baselineDoc.measured
    }
    runs          = @(foreach ($summary in $runSummaries) {
            [ordered]@{
                run        = $summary.Run
                path       = $summary.Path
                verdict    = $summary.Verdict
                capturedAt = $summary.CapturedAt
                exeSha256Prefix = $summary.ExePart
                regressed  = $summary.Regressed
                worse      = $summary.Worse
                unmeasured = $summary.Unmeasured
                better     = $summary.Better
                same       = $summary.Same
            }
        })
    overall       = $combined
    exitCode      = $exitCode
    worsenPct     = $WorsenPct
    comparability = @(foreach ($item in $comparability) {
            [ordered]@{
                key      = $item.Key
                label    = $item.Label
                baseline = $item.Baseline
                runs     = @(foreach ($cell in $item.Runs) { $cell.Value })
                differs  = $item.Differs
            }
        })
    rules         = @(foreach ($rule in $script:Rules) {
            [ordered]@{
                section   = $rule.Section
                key       = $rule.Key
                label     = $rule.Label
                direction = $rule.Direction
                floorAbs  = $rule.FloorAbs
                worsenPct = $(if ($rule.Direction -eq "info" -or $rule.Direction -eq "count") { $null } else { $WorsenPct })
                rule      = $(switch ($rule.Direction) {
                        "count" { "any increase" }
                        "info" { "informational; no verdict" }
                        default { "worsening > floorAbs and > worsenPct" }
                    })
                note      = $rule.Note
            }
        })
    rows          = @(foreach ($row in $rows) {
            [ordered]@{
                section   = $row.Section
                key       = $row.Key
                label     = $row.Label
                kind      = $row.Kind
                direction = $row.Direction
                floorAbs  = $row.FloorAbs
                baseline  = [ordered]@{
                    value    = $row.Baseline.Value
                    status   = $row.Baseline.Status
                    measured = $row.Baseline.Measured
                }
                runs      = @(foreach ($cell in $row.Runs) {
                        [ordered]@{
                            run      = $cell.Run
                            value    = $cell.Value
                            status   = $cell.Status
                            measured = $cell.Measured
                            delta    = $cell.Delta
                            deltaPct = $cell.DeltaPct
                            verdict  = $cell.Verdict
                            note     = $cell.Note
                        }
                    })
                verdict   = $row.Verdict
                worstRun  = $row.WorstRun
            }
        })
    notes         = @(
        "Missing/null values are UNMEASURED, never zero."
        "Regression rule: a gate that was not FAIL now FAILs; a metric worsening by more than its floor and more than $WorsenPct%."
        "Counters have a floor of 0: any increase is a regression."
        $(if ($baselineIsTemplate) { "Baseline measured=false (empty template): every row is UNMEASURED." } else { "Baseline is a measured run." })
    )
}

if ($OutJson) {
    $jsonPath = Get-FullPath $OutJson
    $parent = Split-Path -Parent $jsonPath
    if ($parent -and -not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
    [System.IO.File]::WriteAllText($jsonPath, (($jsonDoc | ConvertTo-Json -Depth 14) + "`n"), $Utf8NoBom)
    Write-Out ""
    Write-Out ("json: {0}" -f $jsonPath)
}

# --- Markdown --------------------------------------------------------------

if ($Markdown) {
    $md = [System.Text.StringBuilder]::new()
    $h = if ($Embedded) { "###" } else { "##" }
    if (-not $Embedded) {
        [void]$md.AppendLine("# Ferrous soak comparison")
        [void]$md.AppendLine("")
        [void]$md.AppendLine(("Baseline: ``{0}`` (verdict {1}, captured {2})" -f
            $baselinePath, (Format-Value $baselineDoc.verdict), (Format-Timestamp $baselineDoc.capturedAt)))
        [void]$md.AppendLine(("Rule: REGRESSED when a gate was not FAIL and is now FAIL, or a metric worsens by more than both its per-metric floor and {0}%." -f $WorsenPct))
        [void]$md.AppendLine("")
    }

    [void]$md.AppendLine("$h Summary")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Run | File | Verdict | Regressed | Worse | Unmeasured | Better | Same |")
    [void]$md.AppendLine("|---|---|---|---|---|---|---|---|")
    foreach ($summary in $runSummaries) {
        [void]$md.AppendLine(("| {0} | ``{1}`` | {2} | {3} | {4} | {5} | {6} | {7} |" -f
            $summary.Run, (Split-Path -Leaf $summary.Path), $summary.Verdict, $summary.Regressed,
            $summary.Worse, $summary.Unmeasured, $summary.Better, $summary.Same))
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("**Overall: {0}** (exit {1})" -f $combined, $exitCode))
    if ($baselineIsTemplate) {
        [void]$md.AppendLine("")
        [void]$md.AppendLine("Baseline `measured=false` (the checked-in empty template): every row is UNMEASURED. Use an accepted real run as the baseline.")
    }
    [void]$md.AppendLine("")

    $diffSettings = if ($baselineIsTemplate) { @() } else { @($comparability | Where-Object { $_.Differs }) }
    if ($diffSettings.Count -gt 0) {
        [void]$md.AppendLine("$h Comparability")
        [void]$md.AppendLine("")
        [void]$md.AppendLine("These settings differ between the baseline and at least one run; the health deltas are not a controlled experiment.")
        [void]$md.AppendLine("")
        $header = "| Setting | Baseline |"
        $rule = "|---|---|"
        for ($i = 0; $i -lt $runSummaries.Count; $i++) {
            $header += " Run $($i + 1) |"
            $rule += "---|"
        }
        [void]$md.AppendLine($header)
        [void]$md.AppendLine($rule)
        foreach ($item in $diffSettings) {
            $line = "| $($item.Label) | $(Format-Value $item.Baseline) |"
            foreach ($cell in $item.Runs) { $line += " $(Format-Value $cell.Value) |" }
            [void]$md.AppendLine($line)
        }
        [void]$md.AppendLine("")
    }

    function Add-MdSection([string]$Section) {
        $sectionRows = @($rows | Where-Object { $_.Section -eq $Section })
        if ($sectionRows.Count -eq 0) { return }
        [void]$md.AppendLine("$h $Section")
        [void]$md.AppendLine("")
        $header = "| Metric | Baseline |"
        $ruleLine = "|---|---|"
        for ($i = 0; $i -lt $runSummaries.Count; $i++) {
            $header += " Run $($i + 1) |"
            $ruleLine += "---|"
        }
        [void]$md.AppendLine($header + " Verdict |")
        [void]$md.AppendLine($ruleLine + "---|")
        foreach ($row in $sectionRows) {
            $baseText = if ($row.Kind -eq "gate") {
                if ($row.Baseline.Value) {
                    $measured = if ($row.Baseline.Measured) { " ($($row.Baseline.Measured))" } else { "" }
                    "$($row.Baseline.Value)$measured"
                } else { "UNMEASURED" }
            } else { Format-Value $row.Baseline.Value }
            $line = "| $(($row.Label -replace '\|', '\|')) | $baseText |"
            foreach ($cell in $row.Runs) {
                $cellText = Get-RunCellText $cell
                $line += " $($cellText -replace '\|', '\|') |"
            }
            $line += " $($row.Verdict) |"
            [void]$md.AppendLine($line)
        }
        [void]$md.AppendLine("")
    }

    Add-MdSection "Gates"
    Add-MdSection "Health"
    Add-MdSection "Derived"
    Add-MdSection "Info"
    [void]$md.AppendLine("Informational rows are shown for completeness; nulls in that section are not counted in the verdict.")
    [void]$md.AppendLine("")

    [void]$md.AppendLine("$h Regression rules (per-metric floors)")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Metric | Direction | Floor abs | Worsen % | Rule |")
    [void]$md.AppendLine("|---|---|---|---|---|")
    foreach ($rule in $script:Rules) {
        $ruleText = switch ($rule.Direction) {
            "count" { "any increase" }
            "info" { "informational; no verdict" }
            default { "worsening > floor and > $WorsenPct%" }
        }
        $floorText = if ($null -eq $rule.FloorAbs) { "-" } else { Format-Value $rule.FloorAbs }
        $pctText = if ($rule.Direction -eq "info" -or $rule.Direction -eq "count") { "-" } else { "$WorsenPct%" }
        [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} |" -f
            $rule.Label, $rule.Direction, $floorText, $pctText, $ruleText))
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine("Missing/null values are UNMEASURED, never zero. A metric that crosses only one threshold is WORSE; both is REGRESSED.")

    $mdPath = Get-FullPath $Markdown
    $parent = Split-Path -Parent $mdPath
    if ($parent -and -not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
    [System.IO.File]::WriteAllText($mdPath, $md.ToString(), $Utf8NoBom)
    Write-Out ""
    Write-Out ("markdown: {0}" -f $mdPath)
}

exit $exitCode
