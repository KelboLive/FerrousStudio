# Workspace test sweep, one `cargo test` per package with a per-package timeout.
#
# `cargo test --workspace` is the normal command and this tool runs the same tests.
# It exists because a single hung test kills the whole run with no clue which package
# hung, and because the shared `target` lock makes one big invocation serialise into a
# 20+ minute wall of silence on this machine. Here every package gets its own log, its
# own duration and its own timeout, and a hang names itself.
#
#   pwsh -File tools\test-workspace.ps1
#   pwsh -File tools\test-workspace.ps1 -TimeoutSeconds 600 -OutDir .\target\sweep
#   pwsh -File tools\test-workspace.ps1 -Package ferrous-render,ferrous-output
#   pwsh -File tools\test-workspace.ps1 -NoBuild
#
# Exit codes: 0 every package ok (or had no tests), 1 a package failed or timed out,
# 2 the package list could not be read.
#
# The summary is written to <OutDir>\summary.csv; per-package logs sit next to it.
# No source or target file is modified. `-NoBuild` skips the one upfront build, so a
# compile error surfaces on the first package instead of before the sweep.

[CmdletBinding()]
param(
    # Kill and report a package whose tests exceed this. The four e2e packages need
    # ~200 s each on a quiet machine; 900 s leaves room for a cold build.
    [ValidateRange(60, 7200)]
    [int]$TimeoutSeconds = 900,

    # Only these packages (default: every workspace member).
    [string[]]$Package,

    # Where the logs and summary.csv go.
    [string]$OutDir = (Join-Path $env:TEMP 'ferrous-workspace-sweep'),

    # Skip the upfront `cargo test --no-run` build.
    [switch]$NoBuild,

    # Repository root (the directory holding Cargo.toml).
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = 'Continue'

$packages = cargo metadata --no-deps --format-version 1 --manifest-path (Join-Path $RepoRoot 'Cargo.toml') |
    ConvertFrom-Json | Select-Object -ExpandProperty packages | Select-Object -ExpandProperty name
if (-not $packages) {
    Write-Error "Could not read the workspace package list from $RepoRoot."
    exit 2
}
$packages = @($packages | Sort-Object)
if ($Package) {
    $wanted = @($Package | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $unknown = @($wanted | Where-Object { $_ -notin $packages })
    if ($unknown.Count -gt 0) {
        Write-Error ("Unknown package(s): " + ($unknown -join ', '))
        exit 2
    }
    $packages = @($packages | Where-Object { $_ -in $wanted })
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

if (-not $NoBuild) {
    Write-Host 'Building test binaries (cargo test --no-run)...'
    & cargo test --no-run --manifest-path (Join-Path $RepoRoot 'Cargo.toml') 2>&1 |
        Set-Content -Path (Join-Path $OutDir 'build.log') -Encoding utf8
    if ($LASTEXITCODE -ne 0) {
        Write-Error "The test build failed; see $OutDir\build.log"
        exit 1
    }
}

$rows = @()
$started = Get-Date
foreach ($pkg in $packages) {
    $log = Join-Path $OutDir "$pkg.log"
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = 'cargo'
    $psi.Arguments = "test -p $pkg --no-fail-fast --manifest-path `"$(Join-Path $RepoRoot 'Cargo.toml')`""
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.WorkingDirectory = $RepoRoot
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $process = [System.Diagnostics.Process]::Start($psi)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    $finished = $process.WaitForExit($TimeoutSeconds * 1000)
    if (-not $finished) {
        try { $process.Kill($true) } catch {}
        $process.WaitForExit(10000) | Out-Null
    }
    $sw.Stop()
    $out = $stdout.Result
    $err = $stderr.Result
    ($out + "`n" + $err) | Set-Content -Path $log -Encoding utf8

    $result = 'ok'
    $passed = 0; $failed = 0; $ignored = 0
    foreach ($m in [regex]::Matches($out, 'test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored')) {
        $passed += [int]$m.Groups[2].Value
        $failed += [int]$m.Groups[3].Value
        $ignored += [int]$m.Groups[4].Value
        if ($m.Groups[1].Value -ne 'ok') { $result = 'failed' }
    }
    if (-not $finished) {
        $result = 'TIMEOUT'
    } elseif ($process.ExitCode -ne 0 -and $result -eq 'ok') {
        $result = 'failed'
    } elseif ($result -eq 'ok' -and $passed -eq 0 -and $failed -eq 0 -and $out -notmatch 'test result') {
        # A package with no test targets is not a failure.
        $result = 'no-tests'
    }

    $rows += [pscustomobject]@{
        Package = $pkg
        Result  = $result
        Passed  = $passed
        Failed  = $failed
        Ignored = $ignored
        Seconds = [math]::Round($sw.Elapsed.TotalSeconds, 1)
    }
    $colour = switch ($result) { 'ok' { 'Green' } 'no-tests' { 'DarkGray' } default { 'Red' } }
    Write-Host ("{0,-30} {1,-8} {2,4} passed {3,3} failed {4,4} ignored {5,8:N1}s" -f
        $pkg, $result, $passed, $failed, $ignored, $sw.Elapsed.TotalSeconds) -ForegroundColor $colour
}

$rows | Export-Csv -Path (Join-Path $OutDir 'summary.csv')

$totalPassed = ($rows | Measure-Object Passed -Sum).Sum
$totalFailed = ($rows | Measure-Object Failed -Sum).Sum
$totalIgnored = ($rows | Measure-Object Ignored -Sum).Sum
Write-Host ''
Write-Host ("total wall time: {0:N1} min" -f ((Get-Date) - $started).TotalMinutes)
Write-Host ("passed={0} failed={1} ignored={2}" -f $totalPassed, $totalFailed, $totalIgnored)
$bad = @($rows | Where-Object { $_.Result -eq 'failed' -or $_.Result -eq 'TIMEOUT' })
if ($bad.Count -gt 0) {
    Write-Host ''
    Write-Host 'Not ok:' -ForegroundColor Red
    $bad | Format-Table Package, Result, Failed, Seconds -AutoSize | Out-String | Write-Host
    Write-Host "Logs: $OutDir"
    exit 1
}
Write-Host 'Every package passed.'
exit 0
