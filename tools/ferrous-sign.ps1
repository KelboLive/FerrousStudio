#requires -Version 5.1
<#
.SYNOPSIS
    Self-signed Authenticode signing for the Ferrous Studio Qt shell.

.DESCRIPTION
    The owner's decision (2026-12-07) is to SELF-SIGN: no CA, no paid
    certificate. This script creates that certificate, signs the shell and the
    staged payload with signtool, verifies the result with
    Get-AuthenticodeSignature, and (optionally) trusts the certificate on one
    machine.

    What self-signing buys: tamper evidence and a stable publisher once the
    certificate is trusted on the machine reading it. What it does NOT buy:
    SmartScreen reputation, a trusted publisher on a machine that has not
    installed the certificate, revocation, or any authentication of an update
    feed. Read docs/SIGNING.md before using any of this.

    The private key lives in a PFX OUTSIDE the repository (default
    D:\FerrousStudio-Pins\signing\ferrous-codesign.pfx). This script refuses to
    write a PFX inside the repository. Never commit a PFX, PVK or the password.

.PARAMETER Mode
    New-Cert  Create the self-signed code-signing certificate and export PFX + CER.
    Sign      Sign the default set (or -Path) with signtool, then verify it.
    Verify    Report status, signer CN, thumbprint and timestamp; exit 1 on a
              file that should be signed but is not Valid.
    Trust     Install the CER into CurrentUser (or LocalMachine with -Machine)
              Root + TrustedPublisher.
    Untrust   Remove the certificate from those two stores (the PFX and the
              private key are not touched).

.PARAMETER Path
    Files (or wildcard patterns) to sign/verify. Default: the development exe,
    the staged payload's ferrous_qt.exe, every ferrous_*.dll in it,
    ferrous-obs-host.exe, and the newest Setup.exe in -OutputDir when present.
    Relative paths resolve against the repository root.

.PARAMETER SetupOnly
    Sign/verify only the newest FerrousStudio-Qt-<version>-Setup.exe in
    -OutputDir. This is the companion step to run AFTER ISCC; the installer is
    never signed inside Inno Setup.

.PARAMETER Subject
    Certificate subject. Default CN=Ferrous Studio (Kelbo Live).

.PARAMETER FriendlyName
    Certificate friendly name. Default "Ferrous Studio (Kelbo Live)".

.PARAMETER PfxPath
    PFX destination for New-Cert, and the PFX read when -UsePfx is given to
    Sign. Must be outside the repository. A metadata JSON with the same stem is
    written next to it (thumbprint, subject, expiry; no secrets).

.PARAMETER CerPath
    CER export path. Default: same folder and stem as -PfxPath, .cer.

.PARAMETER PfxPassword
    PFX password. New-Cert: if omitted, a random password is generated and
    printed ONCE. Sign -UsePfx: required.

.PARAMETER UsePfx
    Sign with /f <pfx> /p <password> instead of the certificate in
    Cert:\CurrentUser\My. The password is visible in the process command line
    while signtool runs; prefer the store (import the PFX once) for day-to-day
    builds.

.PARAMETER KeyAlgorithm
    RSA (default) or ECDSA. RSA 3072 is the compatibility-safe default; ECDSA
    P-256 works with signtool /fd SHA256 on Windows 10/11.

.PARAMETER KeyLength
    RSA key length (2048/3072/4096) or ECDSA curve (256/384/521).

.PARAMETER ValidYears
    Certificate lifetime in years. Default 5.

.PARAMETER TimestampUrl
    RFC 3161 timestamp server. Default http://timestamp.digicert.com.
    Timestamping a self-signed signature still works and keeps the signature
    verifiable after the certificate expires.

.PARAMETER NoTimestamp
    Sign without /tr. Offline builds only; the signature dies with the
    certificate.

.PARAMETER Machine
    Trust/Untrust the LocalMachine stores instead of CurrentUser. Needs an
    elevated shell.

.PARAMETER AllowUntrustedChain
    Accept "signed by the expected certificate but the chain is not trusted on
    this machine" as a pass. Use only for a build machine that has not run
    Trust yet; it never accepts an unsigned or tampered file.

.EXAMPLE
    pwsh -File tools/ferrous-sign.ps1 New-Cert

.EXAMPLE
    pwsh -File tools/ferrous-sign.ps1 Sign

.EXAMPLE
    pwsh -File tools/ferrous-sign.ps1 Verify

.EXAMPLE
    pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly

.EXAMPLE
    pwsh -File tools/ferrous-sign.ps1 Trust
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('New-Cert', 'Sign', 'Verify', 'Trust', 'Untrust')]
    [string]$Mode,

    [string[]]$Path,
    # Additional files/patterns written without -Path. `pwsh -File` flattens an
    # array into separate arguments, so this is the reliable CLI form for a
    # hand-written list:  ferrous-sign.ps1 Sign a.dll b.dll c.exe
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$AdditionalPath,
    [string]$OutputDir = 'target\qt-package',
    [string]$PayloadDir = 'target\qt-package\FerrousStudio-Qt',
    [switch]$SetupOnly,

    [string]$Thumbprint,
    [string]$Subject = 'CN=Ferrous Studio (Kelbo Live)',
    [string]$FriendlyName = 'Ferrous Studio (Kelbo Live)',

    [string]$PfxPath = 'D:\FerrousStudio-Pins\signing\ferrous-codesign.pfx',
    [string]$CerPath,
    [string]$PfxPassword,
    [switch]$UsePfx,

    [ValidateSet('RSA', 'ECDSA')]
    [string]$KeyAlgorithm = 'RSA',
    [int]$KeyLength = 3072,
    [int]$ValidYears = 5,

    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [switch]$NoTimestamp,

    [switch]$Machine,
    [switch]$AllowUntrustedChain,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$script:Failures = 0

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

function Write-Step {
    param([string]$Message)
    Write-Host ''
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-Pass {
    param([string]$Message)
    Write-Host "  PASS  $Message" -ForegroundColor Green
}

function Write-Fail {
    param([string]$Message)
    $script:Failures++
    Write-Host "  FAIL  $Message" -ForegroundColor Red
}

function ConvertTo-FullPath {
    param([Parameter(Mandatory)][string]$Value)
    if ([IO.Path]::IsPathRooted($Value)) {
        return [IO.Path]::GetFullPath($Value)
    }
    return [IO.Path]::GetFullPath((Join-Path $RepoRoot $Value))
}

function Assert-PathOutsideRepository {
    param(
        [Parameter(Mandatory)][string]$Value,
        [Parameter(Mandatory)][string]$Description
    )
    $full = ConvertTo-FullPath $Value
    $root = [IO.Path]::GetFullPath($RepoRoot)
    if ($full.Equals($root, [StringComparison]::OrdinalIgnoreCase) -or
        $full.StartsWith($root + [IO.Path]::DirectorySeparatorChar,
            [StringComparison]::OrdinalIgnoreCase)) {
        throw ("Refusing to write $Description inside the repository: $full`n" +
            'A private key (PFX/PVK), its password and the trust CER must live outside the tree. ' +
            'Use the default D:\FerrousStudio-Pins\signing\ or any path outside ' + $root + '.')
    }
    return $full
}

function Get-MetadataPath {
    return [IO.Path]::ChangeExtension((ConvertTo-FullPath $PfxPath), '.json')
}

function Read-SigningMetadata {
    $path = Get-MetadataPath
    if (Test-Path -LiteralPath $path) {
        try {
            return (Get-Content -LiteralPath $path -Raw | ConvertFrom-Json)
        } catch {
            Write-Warning "Could not read signing metadata ${path}: $($_.Exception.Message)"
        }
    }
    return $null
}

function Find-SignTool {
    $command = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) {
        return $command.Source
    }

    $roots = @(
        'C:\Program Files (x86)\Windows Kits\10\bin',
        'C:\Program Files\Windows Kits\10\bin'
    )
    foreach ($root in $roots) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        $candidate = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^\d+\.\d+\.\d+\.\d+$' } |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
            Where-Object { Test-Path -LiteralPath $_ } |
            Select-Object -First 1
        if ($candidate) {
            return $candidate
        }
    }
    throw ('signtool.exe was not found. Install the Windows SDK signing tools, or add ' +
        'C:\Program Files (x86)\Windows Kits\10\bin\<version>\x64 to PATH.')
}

function Get-CertificateFromStore {
    param([string]$ThumbprintValue)
    if (-not $ThumbprintValue) { return $null }
    $clean = ($ThumbprintValue -replace '[^0-9A-Fa-f]', '').ToUpperInvariant()
    $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$clean" -ErrorAction SilentlyContinue
    if ($cert -and $cert.HasPrivateKey) { return $cert }
    return $null
}

function Resolve-SignerCertificate {
    param([string]$ExplicitThumbprint)

    if ($ExplicitThumbprint) {
        $cert = Get-CertificateFromStore $ExplicitThumbprint
        if (-not $cert) {
            throw ("No code-signing certificate with a private key matches thumbprint " +
                "$ExplicitThumbprint in Cert:\CurrentUser\My. Run New-Cert, or import the PFX " +
                'into CurrentUser\My (see docs/SIGNING.md).')
        }
        return $cert
    }

    $metadata = Read-SigningMetadata
    if ($metadata -and $metadata.thumbprint) {
        $cert = Get-CertificateFromStore $metadata.thumbprint
        if ($cert) { return $cert }
        Write-Warning ("The metadata at $(Get-MetadataPath) names thumbprint " +
            "$($metadata.thumbprint), but that certificate with its private key is not in " +
            'Cert:\CurrentUser\My. Searching by subject instead.')
    }

    $cert = Get-ChildItem -Path Cert:\CurrentUser\My -CodeSigningCert -ErrorAction SilentlyContinue |
        Where-Object { $_.HasPrivateKey -and ($_.Subject -eq $Subject -or $_.FriendlyName -eq $FriendlyName) } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1
    if ($cert) { return $cert }

    throw ("No Ferrous code-signing certificate with a private key was found in " +
        "Cert:\CurrentUser\My (subject '$Subject'). Run 'tools\ferrous-sign.ps1 New-Cert' " +
        'or import the PFX. See docs/SIGNING.md.')
}

# Test files/patterns into a de-duplicated list of existing files.
function Resolve-TargetList {
    param([string[]]$Patterns)

    $files = New-Object System.Collections.Generic.List[string]
    foreach ($pattern in $Patterns) {
        $hasWildcard = $pattern -match '[\*\?]'
        if ($hasWildcard) {
            $full = ConvertTo-FullPath $pattern
            $matches = @(Get-Item -Path $full -ErrorAction SilentlyContinue | Where-Object { -not $_.PSIsContainer })
            if ($matches.Count -eq 0) {
                throw "No file matches '$pattern'."
            }
            foreach ($match in $matches) {
                if (-not $files.Contains($match.FullName)) { $files.Add($match.FullName) }
            }
        } else {
            $full = ConvertTo-FullPath $pattern
            if (-not (Test-Path -LiteralPath $full)) {
                throw "File not found: $full"
            }
            if ((Get-Item -LiteralPath $full).PSIsContainer) {
                throw "Not a file: $full"
            }
            if (-not $files.Contains($full)) { $files.Add($full) }
        }
    }
    return $files.ToArray()
}

function Get-RequestedPatterns {
    $patterns = @()
    if ($Path) { $patterns += $Path }
    if ($AdditionalPath) { $patterns += $AdditionalPath }
    return $patterns
}

function Get-NewestSetup {
    $root = ConvertTo-FullPath $OutputDir
    if (-not (Test-Path -LiteralPath $root)) { return $null }
    return Get-ChildItem -LiteralPath $root -File -Filter 'FerrousStudio-Qt-*-Setup.exe' `
                -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
}

# The default signing set. Missing pieces are reported, not fatal (a dogfood run
# may have only the build-tree exe; a release run has all of it).
function Get-DefaultTargets {
    if ($SetupOnly) {
        $setup = Get-NewestSetup
        if (-not $setup) {
            throw ("No FerrousStudio-Qt-*-Setup.exe in $(ConvertTo-FullPath $OutputDir). " +
                'Compile it with ISCC first, then sign it (never inside ISCC).')
        }
        return @($setup.FullName)
    }

    $targets = New-Object System.Collections.Generic.List[string]

    $buildExe = Join-Path $RepoRoot 'ui-qt\build\ferrous_qt.exe'
    if (Test-Path -LiteralPath $buildExe) {
        $targets.Add($buildExe)
    } else {
        Write-Warning "Default target missing (skipped): $buildExe"
    }

    $payload = ConvertTo-FullPath $PayloadDir
    if (Test-Path -LiteralPath $payload) {
        $stagedExe = Join-Path $payload 'ferrous_qt.exe'
        if (Test-Path -LiteralPath $stagedExe) { $targets.Add($stagedExe) }

        # ferrous_ffi.dll, the fourteen feature FFI DLLs and ferrous_vcam.dll.
        # Deliberately does NOT match Qt6*.dll, kddockwidgets*, WebView2Loader or
        # ffmpeg.exe: those ship as their upstream produced them.
        foreach ($dll in @(Get-ChildItem -LiteralPath $payload -File -Filter 'ferrous_*.dll' |
                Sort-Object Name)) {
            $targets.Add($dll.FullName)
        }

        $obsHost = Join-Path $payload 'ferrous-obs-host.exe'
        if (Test-Path -LiteralPath $obsHost) { $targets.Add($obsHost) }
    } else {
        Write-Warning "Default payload folder missing (skipped): $payload"
    }

    $setup = Get-NewestSetup
    if ($setup) {
        $targets.Add($setup.FullName)
    }

    return $targets.ToArray()
}

function Get-ExpectedThumbprint {
    param([string]$Explicit, $Metadata)
    if ($Explicit) {
        return ($Explicit -replace '[^0-9A-Fa-f]', '').ToUpperInvariant()
    }
    if ($Metadata -and $Metadata.thumbprint) {
        return ([string]$Metadata.thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant()
    }
    return $null
}

function Get-SignatureReport {
    param(
        [Parameter(Mandatory)][string]$File,
        [string]$ExpectedThumbprint,
        [string]$SignToolPath
    )

    $signature = Get-AuthenticodeSignature -LiteralPath $File
    $signer = $signature.SignerCertificate
    $signerCn = $null
    if ($signer) {
        if ($signer.Subject -match 'CN=([^,]+)') { $signerCn = $matches[1] } else { $signerCn = $signer.Subject }
    }

    $timestampText = $null
    if ($signature.TimeStamperCertificate -and $SignToolPath) {
        $verifyOutput = @(& $SignToolPath verify /pa /v $File 2>&1)
        $line = $verifyOutput | Where-Object { $_ -match 'The signature is timestamped:\s*(.+)$' } |
            Select-Object -First 1
        if ($line -and $line -match 'The signature is timestamped:\s*(.+)$') {
            $timestampText = $matches[1].Trim()
        }
    } elseif ($signature.TimeStamperCertificate) {
        $timestampText = "timestamped (TSA certificate valid $($signature.TimeStamperCertificate.NotBefore.ToString('yyyy-MM-dd')) to $($signature.TimeStamperCertificate.NotAfter.ToString('yyyy-MM-dd')))"
    }

    $isSigned = ($null -ne $signer)
    $status = [string]$signature.Status
    $untrustedChain = $isSigned -and -not ($status -eq 'Valid') -and
        ($status -in @('UnknownError', 'NotTrusted'))

    $ok = ($status -eq 'Valid')
    $acceptedUntrusted = $false
    if (-not $ok -and $untrustedChain -and $AllowUntrustedChain) {
        if (-not $ExpectedThumbprint -or
            (($signer.Thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant() -eq $ExpectedThumbprint)) {
            $ok = $true
            $acceptedUntrusted = $true
        }
    }
    if (-not $ok -and $isSigned -and $ExpectedThumbprint -and
        (($signer.Thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant() -ne $ExpectedThumbprint)) {
        $untrustedChain = $false
    }

    return [pscustomobject]@{
        File              = $File
        Status            = $status
        StatusMessage     = [string]$signature.StatusMessage
        Signer            = $signer
        SignerCn          = $signerCn
        Thumbprint        = if ($signer) { $signer.Thumbprint } else { $null }
        Timestamp         = $timestampText
        Ok                = $ok
        AcceptedUntrusted = $acceptedUntrusted
        UntrustedChain    = $untrustedChain
    }
}

function Show-SignatureReport {
    param($Report)
    $label = if ($Report.Ok) {
        if ($Report.AcceptedUntrusted) { 'SIGNED (UNTRUSTED CHAIN)' } else { 'VALID' }
    } else {
        'NOT VALID'
    }
    Write-Host ''
    Write-Host ("  [$label] " + $Report.File) -ForegroundColor $(if ($Report.Ok) { 'Green' } else { 'Red' })
    Write-Host ("    status     : {0}" -f $Report.Status)
    Write-Host ("    signer     : {0}" -f $(if ($Report.SignerCn) { $Report.SignerCn } else { '(none)' }))
    Write-Host ("    thumbprint : {0}" -f $(if ($Report.Thumbprint) { $Report.Thumbprint } else { '(none)' }))
    Write-Host ("    timestamp  : {0}" -f $(if ($Report.Timestamp) { $Report.Timestamp } else { '(none)' }))
    if (-not $Report.Ok) {
        Write-Host ("    reason     : {0}" -f $Report.StatusMessage)
        if ($Report.UntrustedChain) {
            Write-Host ('    hint       : signed correctly, but this machine does not trust the ' +
                'self-signed certificate. Run Trust on this machine, or pass ' +
                '-AllowUntrustedChain for a pre-trust build.') -ForegroundColor Yellow
        }
    }
}

# ---------------------------------------------------------------------------
# New-Cert
# ---------------------------------------------------------------------------

function Invoke-NewCertificate {
    $pfx = Assert-PathOutsideRepository -Value $PfxPath -Description 'the PFX'
    $cer = if ($CerPath) {
        Assert-PathOutsideRepository -Value $CerPath -Description 'the CER'
    } else {
        [IO.Path]::ChangeExtension($pfx, '.cer')
    }
    $metadataPath = Get-MetadataPath

    if ((Test-Path -LiteralPath $pfx) -and -not $Force) {
        throw ("PFX already exists: $pfx`n" +
            'Refusing to overwrite a private key. Back it up/move it, or pass -Force if you ' +
            'intend to replace it (the old certificate stops matching previously signed files).')
    }
    if ((Test-Path -LiteralPath $cer) -and -not $Force) {
        throw "CER already exists: $cer (pass -Force to replace it)."
    }

    if ($ValidYears -lt 1 -or $ValidYears -gt 20) {
        throw "-ValidYears must be between 1 and 20."
    }

    $generatedPassword = $false
    if (-not $PfxPassword) {
        $bytes = New-Object 'byte[]' 16
        $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
        try {
            $rng.GetBytes($bytes)
        } finally {
            $rng.Dispose()
        }
        $PfxPassword = ($bytes | ForEach-Object { $_.ToString('x2') }) -join ''
        $generatedPassword = $true
    }

    $parent = Split-Path -Parent $pfx
    if (-not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }

    Write-Step "Creating a self-signed code-signing certificate ($Subject)"
    $notAfter = (Get-Date).AddYears($ValidYears)
    $parameters = @{
        Type               = 'Custom'
        Subject            = $Subject
        FriendlyName       = $FriendlyName
        CertStoreLocation  = 'Cert:\CurrentUser\My'
        KeyUsage           = @('DigitalSignature')
        KeyExportPolicy    = 'Exportable'
        HashAlgorithm      = 'SHA256'
        NotAfter           = $notAfter
        TextExtension      = @(
            '2.5.29.37={text}1.3.6.1.5.5.7.3.3',  # EKU: Code Signing
            '2.5.29.19={text}'                    # BasicConstraints: CA = false
        )
    }
    if ($KeyAlgorithm -eq 'RSA') {
        if ($KeyLength -notin @(2048, 3072, 4096)) {
            throw '-KeyLength for RSA must be 2048, 3072 or 4096.'
        }
        $parameters['KeyAlgorithm'] = 'RSA'
        $parameters['KeyLength'] = $KeyLength
    } else {
        $curve = switch ($KeyLength) {
            256 { 'ECDSA_P256' }
            384 { 'ECDSA_P384' }
            521 { 'ECDSA_P521' }
            default { throw '-KeyLength for ECDSA must be 256, 384 or 521.' }
        }
        $parameters['KeyAlgorithm'] = $curve
    }

    $cert = New-SelfSignedCertificate @parameters

    try {
        $securePassword = ConvertTo-SecureString -String $PfxPassword -AsPlainText -Force
        Export-PfxCertificate -Cert $cert -FilePath $pfx -Password $securePassword `
            -ChainOption EndEntityCertOnly | Out-Null
        Export-Certificate -Cert $cert -FilePath $cer -Type CERT | Out-Null
    } catch {
        throw ("The certificate was created in Cert:\CurrentUser\My but exporting failed: " +
            "$($_.Exception.Message). Delete the certificate and retry, or export it by hand.")
    }

    $metadata = [pscustomobject]@{
        subject            = $cert.Subject
        friendlyName       = $cert.FriendlyName
        thumbprint         = $cert.Thumbprint
        sha256Fingerprint  = $cert.GetCertHashString('SHA256')
        keyAlgorithm       = $KeyAlgorithm
        keyLength          = $KeyLength
        notBefore          = $cert.NotBefore.ToUniversalTime().ToString('o')
        notAfter           = $cert.NotAfter.ToUniversalTime().ToString('o')
        createdAt          = (Get-Date).ToUniversalTime().ToString('o')
        pfx                = $pfx
        cer                = $cer
        timestampUrl       = $TimestampUrl
        note               = 'Self-signed. Not a CA certificate; no SmartScreen reputation and no revocation.'
    }
    Set-Content -LiteralPath $metadataPath -Value ($metadata | ConvertTo-Json -Depth 4) -Encoding UTF8

    Write-Host ''
    Write-Host 'Certificate created' -ForegroundColor Green
    Write-Host "  subject      : $($cert.Subject)"
    Write-Host "  friendly name: $($cert.FriendlyName)"
    Write-Host "  thumbprint   : $($cert.Thumbprint)"
    Write-Host "  SHA-256 hash : $($cert.GetCertHashString('SHA256'))"
    Write-Host "  EKU          : 1.3.6.1.5.5.7.3.3 (Code Signing)"
    Write-Host "  valid        : $($cert.NotBefore.ToString('yyyy-MM-dd')) .. $($cert.NotAfter.ToString('yyyy-MM-dd'))"
    Write-Host "  PFX          : $pfx"
    Write-Host "  CER          : $cer"
    Write-Host "  metadata     : $metadataPath"
    Write-Host ''
    if ($generatedPassword) {
        Write-Host '  PFX PASSWORD (printed once, not stored anywhere by this script):' -ForegroundColor Yellow
        Write-Host "    $PfxPassword" -ForegroundColor Yellow
        Write-Host '  Save it in the password manager / backup envelope now; without it the PFX cannot be imported.' -ForegroundColor Yellow
    } else {
        Write-Host '  PFX password : the value passed with -PfxPassword (not echoed).'
    }
    Write-Host ''
    Write-Host '  Next steps:' -ForegroundColor Cyan
    Write-Host '    1. Back up the PFX + password somewhere offline (see docs/SIGNING.md).'
    Write-Host '    2. pwsh -File tools/ferrous-sign.ps1 Sign'
    Write-Host '    3. On test machines: pwsh -File tools/ferrous-sign.ps1 Trust (or the certutil one-liner).'
    Write-Host '  This does NOT remove SmartScreen. It never will without CA reputation.'
}

# ---------------------------------------------------------------------------
# Sign
# ---------------------------------------------------------------------------

function Invoke-Sign {
    $signTool = Find-SignTool

    $signer = $null
    if ($UsePfx) {
        $pfx = Assert-PathOutsideRepository -Value $PfxPath -Description 'the PFX'
        if (-not (Test-Path -LiteralPath $pfx)) {
            throw "PFX not found: $pfx (run New-Cert, or restore the backup)."
        }
        if (-not $PfxPassword) {
            throw 'Sign -UsePfx needs -PfxPassword. Prefer importing the PFX once into CurrentUser\My and signing from the store.'
        }
    } else {
        $signer = Resolve-SignerCertificate -ExplicitThumbprint $Thumbprint
    }

    $expectedThumbprint = if ($UsePfx) { $null } else { $signer.Thumbprint }

    $patterns = Get-RequestedPatterns
    $targets = if ($patterns.Count -gt 0) { Resolve-TargetList $patterns } else { Get-DefaultTargets }
    if (-not $targets -or $targets.Count -eq 0) {
        throw 'Nothing to sign: no target file exists (build/package first, or pass -Path).'
    }

    $certificateSubject = if ($UsePfx) { '(signing from PFX)' } else { $signer.Subject }
    $certificateThumbprint = if ($UsePfx) { '(PFX)' } else { $signer.Thumbprint }
    Write-Step "Signing $($targets.Count) file(s)"
    Write-Host "  signtool   : $signTool"
    Write-Host "  certificate: $certificateSubject"
    Write-Host "  thumbprint : $certificateThumbprint"
    Write-Host "  timestamp  : $(if ($NoTimestamp) { '(none)' } else { $TimestampUrl })"

    $signedCount = 0
    foreach ($file in $targets) {
        # Re-signing a valid file is a no-op unless -Force: it keeps package
        # re-runs fast and does not hammer the timestamp server.
        if (-not $Force -and -not $UsePfx) {
            $current = Get-AuthenticodeSignature -LiteralPath $file
            if ($current.SignerCertificate -and
                (($current.SignerCertificate.Thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant() -eq
                    ($signer.Thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant())) {
                Write-Host "  already signed by this certificate, skipping: $file" -ForegroundColor DarkGray
                continue
            }
        }

        $arguments = @('sign')
        if ($UsePfx) {
            $arguments += @('/f', (ConvertTo-FullPath $PfxPath), '/p', $PfxPassword)
        } else {
            $arguments += @('/sha1', $signer.Thumbprint)
        }
        $arguments += @('/fd', 'SHA256')
        if (-not $NoTimestamp) {
            $arguments += @('/td', 'SHA256', '/tr', $TimestampUrl)
        }
        $arguments += $file

        Write-Host ("  signtool sign /fd SHA256{0} {1}" -f `
            $(if ($NoTimestamp) { '' } else { " /td SHA256 /tr $TimestampUrl" }), (Split-Path -Leaf $file)) `
            -ForegroundColor DarkGray

        $output = @(& $signTool @arguments 2>&1)
        $exit = $LASTEXITCODE
        if ($exit -ne 0) {
            Write-Fail "signtool sign failed ($exit) for $file"
            $output | Select-Object -Last 8 | ForEach-Object { Write-Host "    $_" }
            continue
        }
        foreach ($line in $output) {
            if ($line -match 'Successfully signed|Done Adding Additional Store') {
                Write-Host "    $line"
            }
        }
        $signedCount++
    }

    Write-Step 'Verifying the signature (Get-AuthenticodeSignature)'
    $verified = 0
    foreach ($file in $targets) {
        $report = Get-SignatureReport -File $file -ExpectedThumbprint $expectedThumbprint `
            -SignToolPath $signTool
        Show-SignatureReport $report
        if ($report.Ok) {
            $verified++
        } else {
            $script:Failures++
        }
    }

    Write-Host ''
    if ($script:Failures -eq 0 -and $verified -eq $targets.Count) {
        Write-Pass "$verified file(s) verify as $(if ($AllowUntrustedChain) { 'signed by the expected certificate' } else { 'Valid' }); $signedCount newly signed."
    } else {
        Write-Host ("Signing finished with $($targets.Count - $verified) verification failure(s). " +
            'A self-signed certificate only verifies as Valid on a machine that trusts it ' +
            '(Trust), or pass -AllowUntrustedChain for a pre-trust build.') -ForegroundColor Red
    }
}

# ---------------------------------------------------------------------------
# Verify
# ---------------------------------------------------------------------------

function Invoke-Verify {
    $signTool = $null
    try { $signTool = Find-SignTool } catch { Write-Warning $_.Exception.Message }

    $metadata = Read-SigningMetadata
    $expectedThumbprint = Get-ExpectedThumbprint -Explicit $Thumbprint -Metadata $metadata

    $patterns = Get-RequestedPatterns
    $targets = if ($patterns.Count -gt 0) { Resolve-TargetList $patterns } else { Get-DefaultTargets }
    if (-not $targets -or $targets.Count -eq 0) {
        Write-Fail 'Nothing to verify: no target file exists (build/package first, or pass -Path).'
        return
    }

    $trustedRoot = $false
    if ($expectedThumbprint) {
        foreach ($scope in @('CurrentUser', 'LocalMachine')) {
            if (Get-Item -LiteralPath "Cert:\$scope\Root\$expectedThumbprint" `
                    -ErrorAction SilentlyContinue) {
                $trustedRoot = $true
            }
        }
    }

    Write-Step "Verifying $($targets.Count) file(s)"
    if ($expectedThumbprint) {
        Write-Host "  expected thumbprint: $expectedThumbprint"
        Write-Host ("  this machine trusts it as a root: {0}" -f $(if ($trustedRoot) { 'yes' } else { 'NO (clean-machine state)' }))
    }

    $verified = 0
    foreach ($file in $targets) {
        $report = Get-SignatureReport -File $file -ExpectedThumbprint $expectedThumbprint `
            -SignToolPath $signTool
        Show-SignatureReport $report
        if ($report.Ok) {
            $verified++
        } else {
            $script:Failures++
        }
    }

    Write-Host ''
    if ($script:Failures -eq 0 -and $verified -eq $targets.Count) {
        Write-Pass "$verified file(s) verified."
    } else {
        Write-Host ("SUMMARY: {0} of {1} file(s) failed verification." -f `
            ($targets.Count - $verified), $targets.Count) -ForegroundColor Red
    }
}

# ---------------------------------------------------------------------------
# Trust / Untrust
# ---------------------------------------------------------------------------

function Assert-ElevationForMachine {
    $principal = New-Object Security.Principal.WindowsPrincipal(
        [Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Trust/Untrust -Machine needs an elevated PowerShell session (Run as administrator).'
    }
}

function Resolve-TrustThumbprint {
    $metadata = Read-SigningMetadata
    $expected = Get-ExpectedThumbprint -Explicit $Thumbprint -Metadata $metadata
    if ($expected) { return $expected }

    # No metadata and no -Thumbprint: derive it from the CER, so a machine that
    # only has the distributed .cer can still Trust/Untrust it.
    $cer = if ($CerPath) { ConvertTo-FullPath $CerPath } else {
        [IO.Path]::ChangeExtension((ConvertTo-FullPath $PfxPath), '.cer')
    }
    if (Test-Path -LiteralPath $cer) {
        $fromCer = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($cer)
        return ($fromCer.Thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant()
    }

    $cert = Resolve-SignerCertificate
    return $cert.Thumbprint
}

function Add-CertificateToStore {
    param(
        [Parameter(Mandatory)][string]$StorePath,
        [Parameter(Mandatory)][string]$ThumbprintValue,
        [string]$Cer,
        $Certificate
    )
    if (Test-Path -LiteralPath (Join-Path $StorePath $ThumbprintValue)) {
        Write-Host "  already present: $StorePath"
        return
    }

    # Use X509Store.Add, not Import-Certificate: importing into the Root store
    # through the PKI cmdlets raises an interactive "Security Warning" dialog,
    # which wedges an unattended build. The store API writes the same entry with
    # no UI (it still needs elevation for LocalMachine).
    $toAdd = if ($Certificate) {
        $Certificate
    } else {
        New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($Cer)
    }
    $storeName = Split-Path -Leaf $StorePath
    $location = if ($StorePath -match 'LocalMachine') {
        [System.Security.Cryptography.X509Certificates.StoreLocation]::LocalMachine
    } else {
        [System.Security.Cryptography.X509Certificates.StoreLocation]::CurrentUser
    }
    $store = New-Object System.Security.Cryptography.X509Certificates.X509Store($storeName, $location)
    try {
        $store.Open([System.Security.Cryptography.X509Certificates.OpenFlags]::ReadWrite)
        $store.Add($toAdd)
    } finally {
        $store.Close()
    }
    Write-Host "  added: $StorePath"
}

function Invoke-Trust {
    $scope = if ($Machine) { 'LocalMachine' } else { 'CurrentUser' }
    if ($Machine) { Assert-ElevationForMachine }

    $thumbprintValue = Resolve-TrustThumbprint
    $cer = if ($CerPath) { ConvertTo-FullPath $CerPath } else {
        [IO.Path]::ChangeExtension((ConvertTo-FullPath $PfxPath), '.cer')
    }
    $storeCertificate = Get-CertificateFromStore $thumbprintValue
    $cerExists = Test-Path -LiteralPath $cer
    if (-not $cerExists -and -not $storeCertificate) {
        throw ("Neither the CER ($cer) nor the certificate in Cert:\CurrentUser\My exists. " +
            'Run New-Cert first, or pass -CerPath to the .cer you distributed.')
    }

    Write-Step "Trusting $thumbprintValue in $scope\Root and $scope\TrustedPublisher"
    if ($cerExists) {
        $cerCert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($cer)
        $cerThumb = ($cerCert.Thumbprint -replace '[^0-9A-Fa-f]', '').ToUpperInvariant()
        if ($cerThumb -ne $thumbprintValue) {
            throw ("The CER at $cer has thumbprint $cerThumb, not $thumbprintValue. " +
                'Refusing to trust a different certificate than the one that signs the build.')
        }
    }

    Write-Host ''
    Write-Host '  Windows shows a "Security Warning" dialog when a root certificate is installed.' -ForegroundColor Yellow
    Write-Host '  Read the thumbprint it names, then choose Yes. This script waits for that choice.' -ForegroundColor Yellow

    foreach ($storeName in @('Root', 'TrustedPublisher')) {
        Add-CertificateToStore -StorePath "Cert:\$scope\$storeName" -ThumbprintValue $thumbprintValue `
            -Cer $(if ($cerExists) { $cer } else { $null }) -Certificate $storeCertificate
    }

    Write-Host ''
    Write-Host 'Trusted on this machine.' -ForegroundColor Green
    Write-Host '  Root makes the chain valid; TrustedPublisher is the explicit publisher-trust'
    Write-Host '  record that makes UAC show the publisher name instead of "Unknown publisher".'
    Write-Host ''
    Write-Host '  This does NOT stop SmartScreen.' -ForegroundColor Yellow
    Write-Host '  "Windows protected your PC" is reputation-based; a self-signed certificate has no'
    Write-Host '  reputation. Testers still choose More info -> Run anyway, and still compare the hash.'
    Write-Host ''
    Write-Host "  Remove it with: pwsh -File tools/ferrous-sign.ps1 Untrust$(if ($Machine) { ' -Machine' })"
}

function Remove-CertificateFromStore {
    param(
        [Parameter(Mandatory)][string]$StorePath,
        [Parameter(Mandatory)][string]$ThumbprintValue
    )
    $path = Join-Path $StorePath $ThumbprintValue
    if (-not (Test-Path -LiteralPath $path)) {
        Write-Host "  not present: $StorePath"
        return
    }

    # Same reason as Add-CertificateToStore: the cert provider's Remove-Item
    # refuses a Root edit in a non-interactive host ("UI is not allowed"). The
    # store API performs the edit and lets Windows raise its own confirmation.
    $certificate = Get-Item -LiteralPath $path
    $storeName = Split-Path -Leaf $StorePath
    $location = if ($StorePath -match 'LocalMachine') {
        [System.Security.Cryptography.X509Certificates.StoreLocation]::LocalMachine
    } else {
        [System.Security.Cryptography.X509Certificates.StoreLocation]::CurrentUser
    }
    $store = New-Object System.Security.Cryptography.X509Certificates.X509Store($storeName, $location)
    try {
        $store.Open([System.Security.Cryptography.X509Certificates.OpenFlags]::ReadWrite)
        $store.Remove($certificate)
    } finally {
        $store.Close()
    }
    Write-Host "  removed: $StorePath"
}

function Invoke-Untrust {
    $scope = if ($Machine) { 'LocalMachine' } else { 'CurrentUser' }
    if ($Machine) { Assert-ElevationForMachine }

    $thumbprintValue = Resolve-TrustThumbprint
    Write-Step "Removing $thumbprintValue from $scope\Root and $scope\TrustedPublisher"
    Write-Host ''
    Write-Host '  Windows may show a "Security Warning" dialog; choose Yes. This script waits.' -ForegroundColor Yellow
    foreach ($storeName in @('Root', 'TrustedPublisher')) {
        Remove-CertificateFromStore -StorePath "Cert:\$scope\$storeName" `
            -ThumbprintValue $thumbprintValue
    }
    Write-Host ''
    Write-Host 'The certificate and its private key are still in Cert:\CurrentUser\My and in the PFX;'
    Write-Host 'only this machine''s trust decision was removed. Already-signed files keep their'
    Write-Host 'signature and still verify on a machine that trusts the certificate.'
}

# ---------------------------------------------------------------------------
# Dispatch
# ---------------------------------------------------------------------------

try {
    switch ($Mode) {
        'New-Cert' { Invoke-NewCertificate }
        'Sign'     { Invoke-Sign }
        'Verify'   { Invoke-Verify }
        'Trust'    { Invoke-Trust }
        'Untrust'  { Invoke-Untrust }
    }
} catch {
    Write-Host ''
    Write-Host "ERROR: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}

if ($script:Failures -gt 0) {
    Write-Host ''
    Write-Host "RESULT=FAIL ($($script:Failures) failure(s))" -ForegroundColor Red
    exit 1
}

Write-Host ''
Write-Host 'RESULT=PASS' -ForegroundColor Green
exit 0
