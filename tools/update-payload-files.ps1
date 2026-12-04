#requires -Version 5.1
<#
.SYNOPSIS
    Regenerate installer/payload.files.iss from installer/payload.manifest.json.

.DESCRIPTION
    Inno Setup cannot read JSON at compile time. The installer's compile-time
    payload guard is therefore generated from the manifest instead of being
    hand-maintained. tools/check-payload-parity.ps1 compares the checked-in
    include with the manifest and fails when it drifts, so this script is the
    only supported way to update it.

    Idempotent: running it twice writes identical bytes.
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = 'Stop'
$RepoRoot = [IO.Path]::GetFullPath($RepoRoot)

. (Join-Path $PSScriptRoot 'payload-manifest.ps1')

$manifestPath = Get-PayloadManifestPath -RepoRoot $RepoRoot
$manifest = Import-PayloadManifest -Path $manifestPath
$includePath = Join-Path (Join-Path $RepoRoot 'installer') 'payload.files.iss'
$text = New-PayloadIssInclude -Manifest $manifest

$previous = if (Test-Path -LiteralPath $includePath) {
    [IO.File]::ReadAllText($includePath)
} else {
    $null
}

if ($null -ne $previous -and $previous -ceq $text) {
    Write-Host "payload.files.iss is already current ($(@($manifest.files).Count) entries)."
    exit 0
}

# UTF-8 without BOM: ISPP reads it line by line and a BOM confuses the first
# directive on some Inno Setup builds.
$utf8 = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText($includePath, $text, $utf8)
Write-Host ("Wrote {0} ({1} manifest entries, {2} bytes)." -f
    $includePath, @($manifest.files).Count, $text.Length)
