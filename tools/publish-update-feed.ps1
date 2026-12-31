#requires -Version 7.0
<#
.SYNOPSIS
    Publish the signed update feed for a released version in one step.

.DESCRIPTION
    Replaces the manual sequence in docs/UPDATE-CHANNEL.md: generate update.json from the
    published release, sign its exact bytes, verify, refuse to go backwards, upload both files
    to the channel release (update-stable), and re-download the feed from the public URL to
    prove what shipped verifies.

    The private key never leaves this machine and signing stays in tools/update-manifest.ps1 /
    crates/ferrous-update-ffi (same Ed25519 code as the shell's verifier). This script only
    orchestrates. The manifest is written outside the repository (default
    D:\FerrousStudio-Pins\update\stable\update.json) so a signed file is never accidentally
    edited or committed.

    Safety rules:
      - The version release (v<Version>) must already be published with SHA256SUMS and both
        assets, because the manifest binds their sizes and SHA-256.
      - A downgrade is always refused. Re-publishing the same version needs -Force (e.g. after
        a key rotation re-sign).
      - The channel release is always marked pre-release, so it never shows as the latest
        version.
      - -DryRun generates, signs and verifies locally, then stops before uploading.

    Stable channel only for now: tools/release.py writes channel "stable" into the manifest.
    Beta/nightly feeds need that changed first.

.PARAMETER Version
    The published version, e.g. 1.3.1.

.PARAMETER KeyPath
    Raw 32-byte Ed25519 seed. Default D:\FerrousStudio-Pins\signing\update-ed25519.key.

.PARAMETER ManifestPath
    Where to write update.json. Default: D:\FerrousStudio-Pins\update\stable\update.json.

.PARAMETER DryRun
    Generate, sign and verify, but do not upload.

.PARAMETER Force
    Allow re-publishing the same version already in the feed. Never allows a downgrade.

.EXAMPLE
    pwsh -File tools/publish-update-feed.ps1 -Version 1.3.1 -DryRun

.EXAMPLE
    pwsh -File tools/publish-update-feed.ps1 -Version 1.4.0
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Version,

    [string]$KeyPath = 'D:\FerrousStudio-Pins\signing\update-ed25519.key',
    [string]$ManifestPath = 'D:\FerrousStudio-Pins\update\stable\update.json',
    [switch]$DryRun,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$FeedTag = 'update-stable'
$FeedUrl = "https://github.com/KelboLive/FerrousStudio/releases/download/$FeedTag/update.json"

function Fail([string]$Message) {
    Write-Host ''
    Write-Host "ERROR: $Message" -ForegroundColor Red
    exit 1
}

function Invoke-Checked {
    param([Parameter(Mandatory)][scriptblock]$Command, [Parameter(Mandatory)][string]$What)
    & $Command
    if ($LASTEXITCODE -ne 0) { Fail "$What failed with exit code $LASTEXITCODE." }
}

# Compare two semver strings. Returns -1, 0 or 1. Numeric core first; a release outranks its
# own pre-releases; pre-release identifiers compare numerically when numeric, else lexically.
function Compare-Semver([string]$Left, [string]$Right) {
    function Parse([string]$Value) {
        $parts = $Value.Split('-', 2)
        $core = $parts[0].Split('.') | ForEach-Object { [int]$_ }
        $pre = if ($parts.Length -gt 1) { $parts[1].Split('.') } else { $null }
        return @{ Core = $core; Pre = $pre }
    }
    $l = Parse $Left
    $r = Parse $Right
    for ($i = 0; $i -lt 3; $i++) {
        if ($l.Core[$i] -ne $r.Core[$i]) { return ($l.Core[$i] -lt $r.Core[$i]) ? -1 : 1 }
    }
    if ($null -eq $l.Pre -and $null -eq $r.Pre) { return 0 }
    if ($null -eq $l.Pre) { return 1 }
    if ($null -eq $r.Pre) { return -1 }
    for ($i = 0; $i -lt [Math]::Min($l.Pre.Length, $r.Pre.Length); $i++) {
        $a = $l.Pre[$i]; $b = $r.Pre[$i]
        if ($a -eq $b) { continue }
        $an = $a -match '^\d+$'; $bn = $b -match '^\d+$'
        if ($an -and $bn) { return ([int]$a -lt [int]$b) ? -1 : 1 }
        return ($a -lt $b) ? -1 : 1
    }
    return ($l.Pre.Length -lt $r.Pre.Length) ? -1 : (($l.Pre.Length -gt $r.Pre.Length) ? 1 : 0)
}

if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
    Fail "Version must look like 1.3.1 (optionally with a pre-release suffix): $Version"
}
if (-not (Test-Path -LiteralPath $KeyPath)) {
    Fail "Signing key not found: $KeyPath"
}

# 1. The version release must already be published, with the assets the manifest binds.
Write-Host ''
Write-Host "==> Publishing update feed for $Version" -ForegroundColor Cyan
$releaseJson = gh release view "v$Version" --repo KelboLive/FerrousStudio --json assets 2>$null
if ($LASTEXITCODE -ne 0) { Fail "Release v$Version is not published yet. Tag and wait for CI first." }
$assetNames = ($releaseJson | ConvertFrom-Json).assets | ForEach-Object { $_.name }
foreach ($needed in @("FerrousStudio-$Version-Setup.exe", "FerrousStudio-$Version-portable-win64.zip", 'SHA256SUMS')) {
    if ($assetNames -notcontains $needed) { Fail "Release v$Version has no $needed asset." }
}

# 2. Generate the manifest outside the repository.
$parent = Split-Path -Parent $ManifestPath
if ($parent -and -not (Test-Path -LiteralPath $parent)) {
    New-Item -ItemType Directory -Force -Path $parent | Out-Null
}
Write-Host "  manifest : $ManifestPath"
Push-Location $RepoRoot
try {
    Invoke-Checked { python tools/release.py update-json $Version --out $ManifestPath } 'update-json generation'
} finally {
    Pop-Location
}

# 3. Sign and verify (Sign already re-verifies internally; Verify runs it again explicitly).
Invoke-Checked { pwsh -File (Join-Path $RepoRoot 'tools/update-manifest.ps1') Sign -ManifestPath $ManifestPath -KeyPath $KeyPath } 'Sign'
Invoke-Checked { pwsh -File (Join-Path $RepoRoot 'tools/update-manifest.ps1') Verify -ManifestPath $ManifestPath -KeyPath $KeyPath } 'Verify'

# 4. Refuse to go backwards. Read the live feed's version; a missing feed means first publish.
$currentVersion = $null
$feedExists = $true
try {
    $existing = Invoke-WebRequest -Uri $FeedUrl -TimeoutSec 30
    $feedText = if ($existing.Content -is [byte[]]) {
        [System.Text.Encoding]::UTF8.GetString($existing.Content)
    } else {
        [string]$existing.Content
    }
    $currentVersion = ($feedText | ConvertFrom-Json).version
} catch {
    $feedExists = $false
}
if ($currentVersion) {
    $cmp = Compare-Semver $Version $currentVersion
    if ($cmp -lt 0) {
        Fail "Refusing to publish ${Version}: the feed already offers $currentVersion (downgrade)."
    }
    if ($cmp -eq 0 -and -not $Force) {
        Fail "The feed already offers $Version. Pass -Force to re-publish the same version (e.g. after a re-sign)."
    }
    Write-Host "  feed     : $currentVersion -> $Version"
}

if ($DryRun) {
    Write-Host ''
    Write-Host 'Dry run: manifest signed and verified locally; nothing uploaded.' -ForegroundColor Green
    exit 0
}

# 5. Upload both files together; the channel release is always a pre-release.
$signature = "$ManifestPath.sig"
if (-not $feedExists) {
    Invoke-Checked {
        gh release create $FeedTag $ManifestPath $signature --repo KelboLive/FerrousStudio `
            --prerelease --title 'Update feed (stable)' `
            --notes 'Signed ferrous.update/1 manifest for the stable channel. The app fetches update.json and update.json.sig from this release and verifies the Ed25519 signature before trusting it. See docs/UPDATE-CHANNEL.md.'
    } 'update-stable release creation'
} else {
    Invoke-Checked { gh release upload $FeedTag $ManifestPath $signature --repo KelboLive/FerrousStudio --clobber } 'feed upload'
    Invoke-Checked { gh release edit $FeedTag --repo KelboLive/FerrousStudio --prerelease } 'pre-release flag'
}

# 6. Prove what shipped: download from the public URL and verify the exact bytes.
$checkDir = Join-Path ([IO.Path]::GetTempPath()) ('ferrous-feed-check-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $checkDir | Out-Null
try {
    Invoke-WebRequest -Uri $FeedUrl -OutFile (Join-Path $checkDir 'update.json') -TimeoutSec 30
    Invoke-WebRequest -Uri "$FeedUrl.sig" -OutFile (Join-Path $checkDir 'update.json.sig') -TimeoutSec 30
    $localHash = (Get-FileHash -LiteralPath $ManifestPath -Algorithm SHA256).Hash
    $remoteHash = (Get-FileHash -LiteralPath (Join-Path $checkDir 'update.json') -Algorithm SHA256).Hash
    if ($localHash -ne $remoteHash) { Fail 'The downloaded feed differs from the signed manifest.' }
    Invoke-Checked { pwsh -File (Join-Path $RepoRoot 'tools/update-manifest.ps1') Verify -ManifestPath (Join-Path $checkDir 'update.json') -KeyPath $KeyPath } 'round-trip verify'
} finally {
    Remove-Item -LiteralPath $checkDir -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host ''
Write-Host "Update feed published: $Version (stable)" -ForegroundColor Green
exit 0
