#requires -Version 5.1
<#
.SYNOPSIS
    Shared reader for installer/payload.manifest.json (dot-source this file).

.DESCRIPTION
    The Qt payload list lives in exactly one place: installer/payload.manifest.json.
    tools/package-qt.ps1 stages what it lists, tools/check-payload.ps1 audits the
    staged folder against it, tools/check-payload-parity.ps1 compares the derived
    copies that cannot be removed (the CMake post-build list and the Qt CI
    workflow), and installer/payload.files.iss is a generated ISPP include that
    gives Inno Setup the same compile-time guard without a second hand-written
    list.

    These are functions only; dot-source the file and call them. The CLI entry
    point that regenerates the include is tools/update-payload-files.ps1.

    Every failure here is a manifest defect, not a payload defect, so the
    messages name the JSON path that has to change.
#>

$script:PayloadManifestVersion = 1

function Get-PayloadManifestPath {
    param(
        [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
    )
    return (Join-Path (Join-Path $RepoRoot 'installer') 'payload.manifest.json')
}

function Import-PayloadManifest {
    <#
    .SYNOPSIS
        Load and validate the payload manifest.
    #>
    param(
        [string]$Path = (Get-PayloadManifestPath)
    )

    $Path = [IO.Path]::GetFullPath($Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "Payload manifest not found: $Path"
    }

    try {
        $manifest = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    } catch {
        throw "Payload manifest is not valid JSON: $Path ($($_.Exception.Message))"
    }

    if ($null -eq $manifest.manifestVersion -or
        [int]$manifest.manifestVersion -ne $script:PayloadManifestVersion) {
        throw ("Payload manifest version $($manifest.manifestVersion) is not " +
            "$($script:PayloadManifestVersion); update tools/payload-manifest.ps1 and the manifest together.")
    }
    if (-not $manifest.executable) {
        throw 'Payload manifest has no "executable".'
    }
    if (-not $manifest.payloadFolder) {
        throw 'Payload manifest has no "payloadFolder".'
    }
    if (([string]$manifest.payloadFolder) -match '[\\/]') {
        throw 'Payload manifest "payloadFolder" must be a single folder name (no separators).'
    }
    if (-not $manifest.files -or @($manifest.files).Count -eq 0) {
        throw 'Payload manifest has no "files" entries.'
    }
    if (-not $manifest.ffiCrates -or @($manifest.ffiCrates).Count -eq 0) {
        throw 'Payload manifest has no "ffiCrates" entries.'
    }
    if (-not $manifest.licences) {
        throw 'Payload manifest has no "licences" entries.'
    }

    $validStagedBy = @('package-qt', 'windeployqt')
    $validSources = @(
        'cargo', 'build', 'target', 'uigt', 'repo', 'installer',
        'ffmpeg', 'ffmpeg-license', 'kddw-runtime', 'kddw-qml',
        'license-qt', 'license-kddw'
    )

    $seen = @{}
    foreach ($file in $manifest.files) {
        if (-not $file.path) {
            throw 'Payload manifest has a file entry without "path".'
        }
        $relative = [string]$file.path
        if ($relative.StartsWith('/') -or $relative -match '^[A-Za-z]:' -or
            $relative.Contains('\') -or $relative -match '(^|/)\.\.(/|$)') {
            throw "Payload manifest path is not a clean forward-slash relative path: '$relative'"
        }
        if ($seen.ContainsKey($relative.ToLowerInvariant())) {
            throw "Payload manifest lists '$relative' twice (paths are case-insensitive on Windows)."
        }
        $seen[$relative.ToLowerInvariant()] = $true

        if ($validStagedBy -cnotcontains [string]$file.stagedBy) {
            throw "Payload manifest: '$relative' has stagedBy '$($file.stagedBy)' (expected: $($validStagedBy -join ', '))."
        }
        if ([string]$file.stagedBy -eq 'package-qt') {
            if (-not $file.source) {
                throw "Payload manifest: '$relative' is staged by package-qt but has no 'source' property."
            }
            if ($validSources -cnotcontains [string]$file.source) {
                throw "Payload manifest: '$relative' has unknown source '$($file.source)'."
            }
        }
    }

    if (-not $seen.ContainsKey(([string]$manifest.executable).ToLowerInvariant())) {
        throw "Payload manifest: executable '$($manifest.executable)' is not listed in 'files'."
    }

    $licenceIds = @{}
    foreach ($licence in $manifest.licences) {
        if (-not $licence.id -or -not $licence.file) {
            throw 'Payload manifest has a licence entry without "id" or "file".'
        }
        if ($licenceIds.ContainsKey([string]$licence.id)) {
            throw "Payload manifest declares licence id '$($licence.id)' twice."
        }
        $licenceIds[[string]$licence.id] = $true
        $licenceFile = [string]$licence.file
        if (-not $seen.ContainsKey($licenceFile.ToLowerInvariant())) {
            throw ("Payload manifest: licence '$($licence.id)' points at '$licenceFile', " +
                'which is not listed in "files" (so it would never be staged).')
        }
    }
    foreach ($file in $manifest.files) {
        foreach ($id in @($file.licences)) {
            if ($id -and -not $licenceIds.ContainsKey([string]$id)) {
                throw "Payload manifest: '$($file.path)' references undeclared licence id '$id'."
            }
        }
        if ($file.installerAction -and [string]$file.installerAction -ne 'regsvr32') {
            throw "Payload manifest: '$($file.path)' has unknown installerAction '$($file.installerAction)'."
        }
    }

    $crateDlls = @($manifest.ffiCrates | ForEach-Object { [string]$_.dll })
    foreach ($crate in $manifest.ffiCrates) {
        if (-not $crate.crate -or -not $crate.dll) {
            throw 'Payload manifest has an ffiCrates entry without "crate" or "dll".'
        }
        if (-not $seen.ContainsKey(([string]$crate.dll).ToLowerInvariant())) {
            throw "Payload manifest: ffiCrates names '$($crate.dll)' but it is not in 'files'."
        }
        $entry = @($manifest.files | Where-Object { $_.path -eq $crate.dll })
        if ($entry.Count -ne 1 -or [string]$entry[0].source -ne 'cargo') {
            throw "Payload manifest: '$($crate.dll)' must have one file entry with source 'cargo'."
        }
    }
    if (@($crateDlls | Sort-Object -Unique).Count -ne $crateDlls.Count) {
        throw 'Payload manifest: ffiCrates lists a DLL twice.'
    }

    foreach ($rule in @($manifest.allowedDllRules)) {
        if (-not $rule.pattern -or -not $rule.reason) {
            throw 'Payload manifest: every allowedDllRules entry needs "pattern" and "reason".'
        }
        try {
            [void][regex]::new([string]$rule.pattern)
        } catch {
            throw "Payload manifest: allowedDllRules pattern is not a valid regex: $($rule.pattern)"
        }
    }
    if ($manifest.forbiddenQtModules) {
        foreach ($name in @('dllPattern', 'qmlPattern', 'reason')) {
            if (-not $manifest.forbiddenQtModules.$name) {
                throw "Payload manifest: forbiddenQtModules is missing '$name'."
            }
        }
    }

    return $manifest
}

function Get-PayloadFile {
    <#
    .SYNOPSIS
        Return the manifest entries that are staged by package-qt (windeployqt
        entries are deployed by Qt and audited after the fact).
    #>
    param(
        [Parameter(Mandatory)]$Manifest,
        [string[]]$StagedBy = @('package-qt'),
        [switch]$IncludeWindeployqt
    )
    $wanted = @($StagedBy)
    if ($IncludeWindeployqt) {
        $wanted += 'windeployqt'
    }
    return @($Manifest.files | Where-Object { $wanted -contains [string]$_.stagedBy })
}

function Get-PayloadFfiDlls {
    param([Parameter(Mandatory)]$Manifest)
    return @($Manifest.ffiCrates | ForEach-Object { [string]$_.dll })
}

function Get-PayloadFfiCrates {
    param([Parameter(Mandatory)]$Manifest)
    return @($Manifest.ffiCrates | ForEach-Object { [string]$_.crate })
}

function Get-PayloadLicenceFile {
    <#
    .SYNOPSIS
        The payload path declared for a licence id (or $null).
    #>
    param(
        [Parameter(Mandatory)]$Manifest,
        [Parameter(Mandatory)][string]$Id
    )
    $hit = @($Manifest.licences | Where-Object { [string]$_.id -eq $Id }) | Select-Object -First 1
    if ($hit) { return [string]$hit.file }
    return $null
}

function Resolve-PayloadSource {
    <#
    .SYNOPSIS
        Resolve a manifest file entry to the file on this machine.

    .PARAMETER Context
        A hashtable with RepoRoot, InstallerDir, BuildDir, UiQtDir, TargetDir,
        FfmpegExe, FfmpegLicence, KddwRuntime and KddwQmlModule.
    #>
    param(
        [Parameter(Mandatory)]$Entry,
        [Parameter(Mandatory)][hashtable]$Context
    )

    $name = if ($Entry.sourceName) { [string]$Entry.sourceName } else { [string]$Entry.path }
    $source = [string]$Entry.source

    switch ($source) {
        'cargo' { return (Join-Path $Context.TargetDir $name) }
        'build' { return (Join-Path $Context.BuildDir $name) }
        'target' { return (Join-Path $Context.TargetDir $name) }
        'uigt' { return (Join-Path $Context.UiQtDir $name) }
        'repo' { return (Join-Path $Context.RepoRoot $name) }
        'installer' { return (Join-Path $Context.InstallerDir $name) }
        'ffmpeg' { return [string]$Context.FfmpegExe }
        'ffmpeg-license' { return [string]$Context.FfmpegLicence }
        'kddw-runtime' { return [string]$Context.KddwRuntime }
        'kddw-qml' { return (Join-Path $Context.KddwQmlModule $name) }
        'license-qt' { return $null }   # written by Copy-QtLicenses
        'license-kddw' { return $null } # written by Copy-KddwLicenses
        default {
            throw "Payload manifest: '$($Entry.path)' has unresolved source '$source'."
        }
    }
}

function New-PayloadIssInclude {
    <#
    .SYNOPSIS
        Render the Inno Setup (ISPP) compile-time guard for the manifest.

    .DESCRIPTION
        Inno Setup cannot parse JSON at compile time, so the guard is generated
        from this manifest and checked in as installer/payload.files.iss. The
        checked-in copy must match this function's output; check-payload-parity
        fails when it does not. It is a build artefact of the manifest, not a
        second list.
    #>
    param([Parameter(Mandatory)]$Manifest)

    $files = @($Manifest.files)
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add('; <auto-generated>')
    $header = '; Source: installer/payload.manifest.json (manifestVersion {0}); do not edit.' -f $Manifest.manifestVersion
    $lines.Add($header)
    $lines.Add('; Regenerate: pwsh -NoProfile -File tools/update-payload-files.ps1')
    $lines.Add('; Inno Setup has no JSON parser, so this include is the manifest rendered')
    $lines.Add('; as if/error guards. tools/check-payload-parity.ps1 fails when it drifts.')
    $lines.Add('; </auto-generated>')
    $lines.Add('')
    $lines.Add(('#define PayloadManifestVersion {0}' -f $Manifest.manifestVersion))
    $lines.Add(('#define PayloadManifestFileCount {0}' -f $files.Count))
    $lines.Add('')
    foreach ($file in $files) {
        $relative = ([string]$file.path) -replace '/', '\'
        $reason = if ($file.note) { "$relative ($($file.note))" } else { $relative }
        # No single quotes, braces or backslashes-with-escape in the message so
        # ISPP parses it the same way on every Inno Setup build.
        $lines.Add("#if !FileExists(PayloadCheckDir + '\$relative')")
        $lines.Add("  #error Payload is missing $relative - $reason. Run tools/package-qt.ps1 first.")
        $lines.Add('#endif')
    }
    return ($lines -join "`r`n") + "`r`n"
}
