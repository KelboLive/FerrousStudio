#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Verify that the symbols the docs claim are landed still exist in the code.

.DESCRIPTION
    Three documentation errors were found by hand on 2026-12-09, and each one cost something:

      * CLAUDE.md's queue listed five items as remaining that were all built, and a lane was sent
        at finished work (#10, already fixed by the time the checker was written);
      * AUDIT-SUMMARY #35 said "media/camera" when the camera has no GPU path at all;
      * AUDIT-SUMMARY #25 said "count them" about buffers that are host memory, not VRAM.

    The docs are treated as authoritative here - rightly, they are unusually good - which is exactly
    why a stale line is expensive. Every status row names a symbol, so the claim is machine-checkable:
    if the symbol is gone, the line is wrong.

    This script is that check. It does not parse prose; it holds an explicit list of claims, each one
    a (document, symbol, where) triple, and fails if the symbol cannot be found. Adding a claim is a
    one-line edit, which keeps the list honest: it only contains what someone actually verified.

.PARAMETER Verbose
    Print the file each symbol was found in.

.EXAMPLE
    pwsh -File tools/check-doc-claims.ps1

.NOTES
    Exit code 0 when every claim resolves, 1 otherwise. Suitable for CI and for a pre-merge check.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {

# Each claim: the document that makes it, the symbol it names, and where the symbol must live.
# `Where` is a path or glob relative to the repository root.
$claims = @(
    # CLAUDE.md "Landed - do not re-open" list
    @{ Doc = 'CLAUDE.md'; Symbol = 'StopOutcome';                  Where = 'crates/ferrous-output/src' }
    @{ Doc = 'CLAUDE.md'; Symbol = 'StopReport';                   Where = 'crates/ferrous-output/src' }
    @{ Doc = 'CLAUDE.md'; Symbol = 'bytes_written';                Where = 'crates/ferrous-output/src' }
    @{ Doc = 'CLAUDE.md'; Symbol = 'vertical_demanded';            Where = 'crates/ferrous-engine/src' }
    @{ Doc = 'CLAUDE.md'; Symbol = 'frame_serial';                 Where = 'crates/ferrous-capture/src' }
    # SHELL_DRAWS_THE_PREVIEW_RING was claimed here until the redesign (54dfcac, 2026-12-24) removed
    # the shell's whole A/B preview-ring path; nothing in app/src is left to claim.

    # AUDIT-SUMMARY rows are deliberately absent: its "one-line fix" column names the symbol a
    # *proposed* change would touch, not one that has landed. A claim here must be a statement that
    # the work is done, or the check is asserting the wrong thing.

    # Other docs that make a landed claim
    @{ Doc = 'docs/DEVICE-OWNERSHIP.md'; Symbol = 'publish_device_loss'; Where = 'crates/ferrous-engine/src' }
    @{ Doc = 'docs/PLUGIN-ISOLATION.md'; Symbol = 'Backoff';             Where = 'crates/ferrous-capture/src/obs.rs' }
    @{ Doc = 'docs/archive/DESIGN-STABLE-SOURCE-IDS.md'; Symbol = 'DisplayId';   Where = 'crates/ferrous-core/src' }
    @{ Doc = 'docs/archive/DESIGN-STABLE-SOURCE-IDS.md'; Symbol = 'WindowId';    Where = 'crates/ferrous-core/src' }
    @{ Doc = 'docs/GPU-BUDGET.md'; Symbol = 'SEG_TS_INDEX';              Where = 'crates/ferrous-render/src/gpu.rs' }
)

    function Find-Symbol {
        param([string] $Symbol, [string] $Where)
        $path = Join-Path $root $Where
        if (-not (Test-Path $path)) { return @() }
        $item = Get-Item $path
        $files = if ($item.PSIsContainer) {
            Get-ChildItem $path -Recurse -Filter *.rs -ErrorAction SilentlyContinue
        } else {
            @($item)
        }
        $pattern = "\b$([regex]::Escape($Symbol))\b"
        $files | Select-String -Pattern $pattern -ErrorAction SilentlyContinue
    }

    $failures = @()
    $checked = 0
    foreach ($claim in $claims) {
        $checked++
        $pattern = "\b$([regex]::Escape($claim.Symbol))\b"

        # The claim must still be made: a doc that no longer names the symbol is a stale entry in
        # this list, and the list is the thing a reader trusts.
        $docPath = Join-Path $root $claim.Doc
        $docHit = if (Test-Path $docPath) {
            Select-String -Path $docPath -Pattern $pattern -ErrorAction SilentlyContinue
        } else {
            $null
        }
        if (-not $docHit) {
            $failures += $claim
            Write-Host ("  STALE    {0,-34} {1} no longer names it - drop or update the claim" -f $claim.Symbol, $claim.Doc) -ForegroundColor Yellow
            continue
        }

        $hit = Find-Symbol -Symbol $claim.Symbol -Where $claim.Where
        if (-not $hit) {
            $failures += $claim
            Write-Host ("  MISSING  {0,-34} {1}  (expected in {2})" -f $claim.Symbol, $claim.Doc, $claim.Where) -ForegroundColor Red
        } elseif ($VerbosePreference -ne 'SilentlyContinue') {
            $first = $hit | Select-Object -First 1
            $rel = $first.Path.Replace($root + [IO.Path]::DirectorySeparatorChar, '')
            Write-Host ("  ok       {0,-34} {1}" -f $claim.Symbol, $rel) -ForegroundColor DarkGray
        }
    }

    Write-Host ''
    if ($failures.Count -gt 0) {
        Write-Host ("FAIL: {0} of {1} doc claims name a symbol that is not in the code." -f $failures.Count, $checked) -ForegroundColor Red
        Write-Host 'Fix the document, or restore the code. A doc that names a missing symbol is stale.'
        exit 1
    }
    Write-Host ("PASS: all {0} doc claims resolve." -f $checked) -ForegroundColor Green
    exit 0
}
finally {
    Pop-Location
}
