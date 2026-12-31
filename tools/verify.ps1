<#
.SYNOPSIS
    One entry point for the pre-commit gates, per crate or for the whole workspace.

.DESCRIPTION
    Agents previously had to remember eight gates from docs/AGENT-GUIDE.md, in the right
    order, and the per-crate loop in docs/BUILD-DISCIPLINE.md disagreed with the gate list
    (workspace clippy on every edit). This script is the single loop:

      pwsh -File tools/verify.ps1 -Crate ferrous-engine   # edit loop: check, test, clippy, fmt
      pwsh -File tools/verify.ps1 -Full                    # merge: workspace clippy + tests + doc gates

    Per-crate mode runs `cargo check`, `cargo test`, `cargo clippy --all-targets` and
    `cargo fmt --check` for that package only, then the doc gates (generated indexes,
    doc claims, links, file size). -Full runs the workspace clippy and test suites plus
    the doc gates. -Full is NOT CI-equivalent: CI additionally runs actionlint,
    `python -m unittest discover -s tools`, `cargo machete`, `cargo deny check`,
    `cargo doc` and nextest plus doc tests (see CONTRIBUTING.md). Steps run in order and stop at the first failure, printing which gate
    failed and how to fix it. Nothing is written except by the generators in --check
    mode (which never write).

    -Crate accepts a package name as in Cargo.toml (`ferrous` for the app, `ferrous-engine`,
    `ferrous-render`, ...). -Full and -Crate are mutually exclusive; with neither, the
    script prints usage and exits 2.

.NOTES
    Exit code 0 when every gate passes, 1 on the first failing gate, 2 on bad arguments.
    Doc gates need Python 3 and PowerShell 7. Cargo gates need the Rust toolchain.
#>
[CmdletBinding()]
param(
    [string] $Crate,
    [switch] $Full
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    if ($Full -and $Crate) {
        Write-Host 'Pass either -Crate or -Full, not both.'
        exit 2
    }
    if (-not $Full -and -not $Crate) {
        Write-Host 'Usage: pwsh -File tools/verify.ps1 -Crate <package>   # per-crate edit loop'
        Write-Host '       pwsh -File tools/verify.ps1 -Full              # workspace gates before merging'
        exit 2
    }

    $script:failed = $false
    function Invoke-Gate {
        param(
            [string] $Name,
            [string] $Fix,
            [scriptblock] $Body
        )
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        Write-Host "== $Name"
        & $Body
        $code = $LASTEXITCODE
        $sw.Stop()
        if ($code -ne 0) {
            Write-Host "FAIL: $Name (exit $code, $([int]$sw.Elapsed.TotalSeconds)s). $Fix"
            $script:failed = $true
            return $false
        }
        Write-Host "ok: $Name ($([int]$sw.Elapsed.TotalSeconds)s)"
        return $true
    }

    function Invoke-DocGates {
        if (-not (Invoke-Gate 'generated indexes up to date' 'Run: python tools/generate-code-map.py; python tools/generate-env-index.py' { python tools/generate-code-map.py --check; python tools/generate-env-index.py --check })) { return $false }
        if (-not (Invoke-Gate 'doc claims' 'Fix the stale claim in the doc, or update tools/check-doc-claims.ps1.' { pwsh -File tools/check-doc-claims.ps1 })) { return $false }
        if (-not (Invoke-Gate 'doc links' 'Fix the broken relative link.' { python tools/check_links.py })) { return $false }
        if (-not (Invoke-Gate 'file size' 'Split the file, or add a debt-register entry in tools/check-file-size.ps1.' { pwsh -File tools/check-file-size.ps1 })) { return $false }
        return $true
    }

    if ($Crate) {
        if (-not (Invoke-Gate "cargo check -p $Crate" 'Fix the compile errors above.' { cargo check -p $Crate --locked })) { exit 1 }
        if (-not (Invoke-Gate "cargo test -p $Crate" 'Fix the failing test above.' { cargo test -p $Crate --locked })) { exit 1 }
        if (-not (Invoke-Gate "cargo clippy -p $Crate" 'Fix the clippy warnings above.' { cargo clippy -p $Crate --all-targets --locked -- -D warnings })) { exit 1 }
        if (-not (Invoke-Gate "cargo fmt -p $Crate" 'Run: cargo fmt -p $Crate' { cargo fmt -p $Crate -- --check })) { exit 1 }
    } else {
        if (-not (Invoke-Gate 'cargo clippy --workspace' 'Fix the clippy warnings above.' { cargo clippy --workspace --all-targets --locked -- -D warnings })) { exit 1 }
        if (-not (Invoke-Gate 'cargo fmt --all' 'Run: cargo fmt --all' { cargo fmt --all -- --check })) { exit 1 }
        if (-not (Invoke-Gate 'cargo test --workspace' 'Fix the failing test above; see docs/BUILD-DISCIPLINE.md for the per-crate loop.' { cargo test --workspace --locked })) { exit 1 }
    }

    if (-not (Invoke-DocGates)) { exit 1 }
    Write-Host 'All gates passed.'
    exit 0
}
finally {
    Pop-Location
}
