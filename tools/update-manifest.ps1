#requires -Version 5.1
<#
.SYNOPSIS
    Generate the update-signing key, sign a ferrous.update/1 manifest, and verify the detached
    signature.

.DESCRIPTION
    The update feed is authenticated by an Ed25519 signature over the manifest file's EXACT bytes
    (docs/UPDATE-CHANNEL.md). This wrapper is the release procedure; the crypto lives in the
    `ferrous-update-tool` bin of crates/ferrous-update-ffi (`--features tooling`) so signing and
    verification use the same ed25519-dalek code as the shell's verifier. PowerShell never touches a
    key or a signature itself.

    **Exact-bytes rule:** `update.json` is signed as it sits on disk. Do not edit it, re-save it,
    pretty-print it, change its key order or add a trailing newline after signing - verification
    will fail (that is the point). If the manifest changes, sign it again.

    The private key is the raw 32-byte Ed25519 seed at
    D:\FerrousStudio-Pins\signing\update-ed25519.key by default (outside the repository; this
    script refuses to create it inside the tree). New-Key also restricts its ACL to the current
    user and writes a metadata JSON beside it with the public key hex and key id (the public key is
    compiled into ui-qt/updatebridge.cpp).

.PARAMETER Mode
    New-Key  Generate the Ed25519 key (refuses to replace one without -Force).
    Sign     Sign a manifest and write <manifest>.sig (or -SignaturePath).
    Verify   Verify a manifest against -PublicKey, the key metadata, or the key file.

.PARAMETER ManifestPath
    The `ferrous.update/1` JSON file to sign or verify.

.PARAMETER SignaturePath
    Signature file. Default: `<ManifestPath>.sig`, the name the shell fetches.

.PARAMETER KeyPath
    Raw 32-byte Ed25519 seed. Default D:\FerrousStudio-Pins\signing\update-ed25519.key.

.PARAMETER MetadataPath
    Public-key metadata JSON. Default: the key path with a .json extension.

.PARAMETER PublicKey
    Verify with this 64-hex public key instead of the metadata/key file.

.EXAMPLE
    pwsh -File tools/update-manifest.ps1 New-Key

.EXAMPLE
    pwsh -File tools/update-manifest.ps1 Sign -ManifestPath D:\FerrousStudio-Pins\update\beta\update.json

.EXAMPLE
    pwsh -File tools/update-manifest.ps1 Verify -ManifestPath D:\FerrousStudio-Pins\update\beta\update.json
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('New-Key', 'Sign', 'Verify')]
    [string]$Mode,

    [string]$ManifestPath,
    [string]$SignaturePath,
    [string]$KeyPath = 'D:\FerrousStudio-Pins\signing\update-ed25519.key',
    [string]$MetadataPath,
    [string]$PublicKey,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))

function ConvertTo-FullPath {
    param([Parameter(Mandatory)][string]$Value)
    if ([IO.Path]::IsPathRooted($Value)) {
        return [IO.Path]::GetFullPath($Value)
    }
    return [IO.Path]::GetFullPath((Join-Path $RepoRoot $Value))
}

function Assert-OutsideRepository {
    param(
        [Parameter(Mandatory)][string]$Value,
        [Parameter(Mandatory)][string]$Description
    )
    $full = ConvertTo-FullPath $Value
    $root = [IO.Path]::GetFullPath($RepoRoot)
    if ($full.Equals($root, [StringComparison]::OrdinalIgnoreCase) -or
        $full.StartsWith($root + [IO.Path]::DirectorySeparatorChar,
            [StringComparison]::OrdinalIgnoreCase)) {
        throw ("Refusing to write the $Description inside the repository: $full`n" +
            'The update signing key and its metadata live outside the tree ' +
            '(default D:\FerrousStudio-Pins\signing\). Never commit a private key.')
    }
    return $full
}

function Invoke-UpdateTool {
    param([Parameter(Mandatory)][string[]]$ToolArguments)

    # Capture the tool's stdout separately: cargo writes its own diagnostics to stderr, and the
    # tool writes exactly one JSON object to stdout (including on failure).
    $stdoutPath = Join-Path ([IO.Path]::GetTempPath()) ('ferrous-update-tool-' + [guid]::NewGuid().ToString('N') + '.json')
    try {
        Push-Location $RepoRoot
        try {
            & cargo run --quiet --release --locked -p ferrous-update-ffi --features tooling `
                --bin ferrous-update-tool -- @ToolArguments 1> $stdoutPath
            $exitCode = $LASTEXITCODE
        } finally {
            Pop-Location
        }

        $text = if (Test-Path -LiteralPath $stdoutPath) {
            (Get-Content -LiteralPath $stdoutPath -Raw -ErrorAction SilentlyContinue)
        } else {
            ''
        }
        $json = $null
        if ($text -and $text.Trim()) {
            try { $json = $text | ConvertFrom-Json } catch { $json = $null }
        }

        if ($exitCode -ne 0) {
            if ($json -and $json.error) {
                throw ("The update tool failed (code $($json.error.code)): " + $json.error.message)
            }
            throw "The update tool failed with exit code $exitCode and no parsable output."
        }
        if (-not $json) {
            throw 'The update tool returned no JSON. Run it by hand to see the error.'
        }
        return $json
    } finally {
        Remove-Item -LiteralPath $stdoutPath -Force -ErrorAction SilentlyContinue
    }
}

function Restrict-KeyAcl {
    param([Parameter(Mandatory)][string]$Path)
    $principal = "${env:USERDOMAIN}\${env:USERNAME}"
    $output = & icacls $Path /inheritance:r /grant:r "${principal}:(R,W)" 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw ("The key was created but its ACL could not be restricted (icacls exit " +
            "$LASTEXITCODE):`n$($output -join "`n")`nFix it by hand before using the key, or " +
            'delete the key and run New-Key again.')
    }
    $acl = Get-Acl -LiteralPath $Path
    if ($acl.Access.Count -ne 1 -or
        $acl.Access[0].IdentityReference.Value -notlike "*$env:USERNAME") {
        Write-Warning ("Review the key ACL; expected only $principal to have access:`n" +
            (($acl.Access | ForEach-Object {
                "  $($_.IdentityReference) $($_.FileSystemRights) $($_.AccessControlType)"
            }) -join "`n"))
    }
    Write-Host "  ACL       : $principal (R,W) only"
}

function Invoke-NewKey {
    $key = Assert-OutsideRepository -Value $KeyPath -Description 'update signing key'
    $metadata = if ($MetadataPath) {
        Assert-OutsideRepository -Value $MetadataPath -Description 'public-key metadata'
    } else {
        [IO.Path]::ChangeExtension($key, '.json')
    }

    if ((Test-Path -LiteralPath $key) -and -not $Force) {
        throw ("The update signing key already exists: $key`n" +
            'Refusing to replace it. A published release may be signed with it. Back it up, or ' +
            'pass -Force only if you are deliberately rotating and have kept the old key.')
    }

    $parent = Split-Path -Parent $key
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }

    Write-Host ''
    Write-Host "==> Generating an Ed25519 update signing key" -ForegroundColor Cyan
    $arguments = @('new-key', '--key', $key)
    if ($Force) { $arguments += '--force' }
    $result = Invoke-UpdateTool -ToolArguments $arguments

    Restrict-KeyAcl -Path $key

    $document = [pscustomobject]@{
        algorithm  = 'ed25519'
        keyFile    = $key
        publicKey  = [string]$result.public_key_hex
        keyId      = [string]$result.key_id
        createdAt  = (Get-Date).ToUniversalTime().ToString('o')
        note       = ('Raw 32-byte Ed25519 seed (private). The public key is compiled into ' +
            'ui-qt/updatebridge.cpp as the beta-channel update key. Back up the key offline; ' +
            'never commit it. Rotation: docs/UPDATE-CHANNEL.md.')
    }
    Set-Content -LiteralPath $metadata -Value ($document | ConvertTo-Json -Depth 4) -Encoding UTF8

    Write-Host ''
    Write-Host 'Update signing key created' -ForegroundColor Green
    Write-Host "  key file  : $key"
    Write-Host "  metadata  : $metadata"
    Write-Host "  public key: $($result.public_key_hex)"
    Write-Host "  key id    : $($result.key_id)"
    Write-Host ''
    Write-Host '  Next:' -ForegroundColor Cyan
    Write-Host '    1. Back up the key file and metadata somewhere offline (two copies).'
    Write-Host '    2. Put the public key in the update keys in ui-qt/updatebridge.cpp.'
    Write-Host '    3. Sign a manifest: tools\update-manifest.ps1 Sign -ManifestPath <update.json>'
    Write-Host '  The private key never leaves this machine and must never be committed.'
}

function Invoke-Sign {
    if (-not $ManifestPath) { throw 'Sign needs -ManifestPath.' }
    $manifest = ConvertTo-FullPath $ManifestPath
    if (-not (Test-Path -LiteralPath $manifest)) { throw "Manifest not found: $manifest" }
    if ((Get-Item -LiteralPath $manifest).PSIsContainer) { throw "Not a file: $manifest" }
    $key = Assert-OutsideRepository -Value $KeyPath -Description 'update signing key'
    if (-not (Test-Path -LiteralPath $key)) {
        throw "Signing key not found: $key (run New-Key first)."
    }
    $signature = if ($SignaturePath) {
        ConvertTo-FullPath $SignaturePath
    } else {
        [IO.Path]::GetFullPath($manifest + '.sig')
    }

    Write-Host ''
    Write-Host "==> Signing the manifest's exact bytes" -ForegroundColor Cyan
    Write-Host "  manifest : $manifest"
    $arguments = @('sign', '--key', $key, '--manifest', $manifest, '--signature', $signature)
    $result = Invoke-UpdateTool -ToolArguments $arguments

    # Prove the file just written verifies, with the same code path the shell uses.
    $verified = Invoke-UpdateTool -ToolArguments @(
        'verify', '--key', $key, '--manifest', $manifest, '--signature', $signature
    )

    Write-Host ''
    Write-Host 'Manifest signed and verified' -ForegroundColor Green
    Write-Host "  version   : $($result.version) ($($result.channel))"
    Write-Host "  key id    : $($result.key_id)"
    Write-Host "  sha256    : $($result.manifest_sha256)"
    Write-Host "  bytes     : $($result.manifest_bytes)"
    Write-Host "  signature : $signature"
    Write-Host '  Publish update.json and update.json.sig together; do not edit the manifest now.'
    if (-not $verified.valid) {
        throw 'The signature did not verify immediately after signing.'
    }
}

function Invoke-Verify {
    if (-not $ManifestPath) { throw 'Verify needs -ManifestPath.' }
    $manifest = ConvertTo-FullPath $ManifestPath
    if (-not (Test-Path -LiteralPath $manifest)) { throw "Manifest not found: $manifest" }
    $signature = if ($SignaturePath) {
        ConvertTo-FullPath $SignaturePath
    } else {
        [IO.Path]::GetFullPath($manifest + '.sig')
    }

    $keyArgument = $PublicKey
    if (-not $keyArgument) {
        $metadata = if ($MetadataPath) {
            ConvertTo-FullPath $MetadataPath
        } else {
            [IO.Path]::ChangeExtension((ConvertTo-FullPath $KeyPath), '.json')
        }
        if (Test-Path -LiteralPath $metadata) {
            $info = Get-Content -LiteralPath $metadata -Raw | ConvertFrom-Json
            $keyArgument = [string]$info.publicKey
        } elseif (Test-Path -LiteralPath (ConvertTo-FullPath $KeyPath)) {
            $keyArgument = ConvertTo-FullPath $KeyPath
        } else {
            throw 'Verify needs -PublicKey, the key metadata, or the key file.'
        }
    }

    Write-Host ''
    Write-Host '==> Verifying the manifest signature (exact bytes)' -ForegroundColor Cyan
    $result = Invoke-UpdateTool -ToolArguments @(
        'verify', '--key', $keyArgument, '--manifest', $manifest, '--signature', $signature
    )
    Write-Host ''
    Write-Host 'Signature verified' -ForegroundColor Green
    Write-Host "  version   : $($result.version) ($($result.channel))"
    Write-Host "  key id    : $($result.key_id)"
    Write-Host "  public key: $($result.public_key_hex)"
    Write-Host "  sha256    : $($result.manifest_sha256)"
    Write-Host "  bytes     : $($result.manifest_bytes)"
}

try {
    switch ($Mode) {
        'New-Key' { Invoke-NewKey }
        'Sign'    { Invoke-Sign }
        'Verify'  { Invoke-Verify }
    }
} catch {
    Write-Host ''
    Write-Host "ERROR: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}

exit 0
