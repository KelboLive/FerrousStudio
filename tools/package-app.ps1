#requires -Version 5.1
<#
.SYNOPSIS
    Build, stage, verify and zip the classic egui application.

.DESCRIPTION
    This packages the app that ships: target\release\ferrous.exe.

    It stages only what the egui app needs and loads itself:

      ferrous.exe                 the shell (window title "Ferrous Studio")
      ffmpeg.exe, ffprobe.exe     the bundled GPL FFmpeg build, beside the exe
      ferrous-obs-host.exe        the OBS plugin host (ferrous_obs::host_path)
      ferrous_vcam.dll            the virtual-camera source, renamed from ferrous_vcam_source.dll
      WebView2Loader.dll          loader for the browser docks (see docs/PACKAGING.md)
      plugins\                    the example plugin (the app scans <exe>\plugins)
      LICENSE, THIRD-PARTY-NOTICES.md, licenses\, README.txt

    It deliberately stages no foreign runtime or ABI DLLs: the egui binary links its Rust crates
    statically and loads none of them.

    The zip is built and extracted/launched from a temporary directory before anything is put
    in dist\. A failed launch leaves dist\ untouched. Verification uses a throwaway
    FERROUS_CONFIG_DIR/APPDATA/TEMP so the user's real profile is never written to.

.PARAMETER OutputDir
    Where the finished artefacts go. Default: dist. A path inside release\ is refused.

.PARAMETER StagingDir
    Working directory for the staged tree, the pre-verification zip and the verify evidence.
    Default: target\app-package. Must not be inside release\, dist\ or dist-redist\.

.PARAMETER TargetDir
    Cargo release output. Default: target\release.

.PARAMETER FfmpegPath
    ffmpeg.exe to bundle. Defaults to $env:FFMPEG_BIN, then dist\ffmpeg.exe, then PATH.
    ffprobe.exe is taken from -FfprobePath, else from beside ffmpeg.

.PARAMETER FfprobePath
    ffprobe.exe to bundle. Defaults to the ffprobe beside the chosen ffmpeg.exe, then
    $env:FFMPEG_BIN, then dist\, then PATH.

.PARAMETER SkipBuild
    Package the existing target\release output. Without it, cargo builds ferrous plus the three
    helper crates first (ferrous-vcam-source, ferrous-obs-host, ferrous-example-plugin).

.PARAMETER Force
    Replace an existing zip/SHA256SUMS in OutputDir and an existing staging directory. Without
    it the script refuses rather than overwrite.

.PARAMETER Sign
    Opt-in self-signed Authenticode signing of ferrous.exe, ferrous-obs-host.exe,
    ferrous_vcam.dll and plugins\*.dll through tools/ferrous-sign.ps1, before zipping.
    Off by default; see docs/SIGNING.md. This does not remove SmartScreen.

.PARAMETER SkipSign
    Explicit "do not sign" (the default). Accepted so a release script can spell the intent
    out; it cannot be combined with -Sign.

.PARAMETER SignThumbprint
    Certificate thumbprint for -Sign. Default: the one recorded beside the PFX by
    tools/ferrous-sign.ps1 New-Cert.

.PARAMETER TimestampUrl
    RFC 3161 timestamp server for -Sign. Default http://timestamp.digicert.com.

.PARAMETER SignAllowUntrusted
    Accept a signature by the expected certificate whose chain is not trusted on this machine.

.EXAMPLE
    pwsh -File tools/package-app.ps1

.EXAMPLE
    pwsh -File tools/package-app.ps1 -SkipBuild -FfmpegPath D:\ffmpeg\bin\ffmpeg.exe
#>
[CmdletBinding()]
param(
    [string]$OutputDir = 'dist',
    [string]$StagingDir = 'target\app-package',
    [string]$TargetDir = 'target\release',
    [string]$FfmpegPath,
    [string]$FfprobePath,
    [switch]$SkipBuild,
    [switch]$Force,
    [switch]$Sign,
    [switch]$SkipSign,
    [string]$SignThumbprint,
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [switch]$SignAllowUntrusted
)

$ErrorActionPreference = 'Stop'

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))

if ($Sign -and $SkipSign) {
    throw '-Sign and -SkipSign are mutually exclusive.'
}

# ---------------------------------------------------------------------------
# Small helpers
# ---------------------------------------------------------------------------

function Resolve-FullPath {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string]$Base = $RepoRoot
    )
    if ([IO.Path]::IsPathRooted($Path)) {
        return [IO.Path]::GetFullPath($Path)
    }
    return [IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Write-Step {
    param([string]$Message)
    Write-Host ''
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Assert-PathExists {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Description
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        throw "$Description not found: $Path"
    }
}

function Test-PathUnder {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Parent
    )
    $pathFull = [IO.Path]::GetFullPath($Path)
    $parentFull = [IO.Path]::GetFullPath($Parent)
    return ($pathFull -eq $parentFull) -or
        $pathFull.StartsWith($parentFull + [IO.Path]::DirectorySeparatorChar,
            [StringComparison]::OrdinalIgnoreCase)
}

function Get-FirstExistingPath {
    param([string[]]$Candidates)
    foreach ($candidate in $Candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate)) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    return $null
}

function Get-Sha256 {
    param([Parameter(Mandatory)][string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

# The app uses `ffmpeg.exe` beside itself, then `ffmpeg\bin\ffmpeg.exe`, then PATH
# (crates/ferrous-encode/src/ffmpeg.rs, `locate`). A shipped package must therefore put the
# binary next to ferrous.exe. CI exports FFMPEG_BIN from the pinned action; a local tree keeps
# it in dist\. PATH is the last resort and warns: it is not the pinned build.
function Resolve-Ffmpeg {
    param([string]$Explicit)
    if ($Explicit) {
        $path = Resolve-FullPath $Explicit
        Assert-PathExists $path 'ffmpeg.exe (-FfmpegPath)'
        return $path
    }
    if ($env:FFMPEG_BIN) {
        $candidate = Join-Path $env:FFMPEG_BIN 'ffmpeg.exe'
        if (Test-Path -LiteralPath $candidate) {
            return [IO.Path]::GetFullPath($candidate)
        }
    }
    $dist = Join-Path $RepoRoot 'dist\ffmpeg.exe'
    if (Test-Path -LiteralPath $dist) {
        return [IO.Path]::GetFullPath($dist)
    }
    $onPath = Get-Command ffmpeg -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) {
        Write-Warning "Bundling FFmpeg from PATH ($($onPath.Source)); a release should use the pinned build (docs/FFMPEG_SOURCE.md)."
        return $onPath.Source
    }
    throw ("ffmpeg.exe was not found. Pass -FfmpegPath, set FFMPEG_BIN (the pinned CI action), " +
        'or put it at dist\ffmpeg.exe. A portable package without FFmpeg cannot record.')
}

# ffprobe is used for joining recording segments (ferrous-output/src/join.rs looks for it
# beside the configured ffmpeg, else on PATH). The pinned FFmpeg build ships both.
function Resolve-Ffprobe {
    param([string]$Explicit, [Parameter(Mandatory)][string]$FfmpegExe)
    if ($Explicit) {
        $path = Resolve-FullPath $Explicit
        Assert-PathExists $path 'ffprobe.exe (-FfprobePath)'
        return $path
    }
    $beside = Join-Path (Split-Path -Parent $FfmpegExe) 'ffprobe.exe'
    if (Test-Path -LiteralPath $beside) {
        return [IO.Path]::GetFullPath($beside)
    }
    if ($env:FFMPEG_BIN) {
        $candidate = Join-Path $env:FFMPEG_BIN 'ffprobe.exe'
        if (Test-Path -LiteralPath $candidate) {
            return [IO.Path]::GetFullPath($candidate)
        }
    }
    $dist = Join-Path $RepoRoot 'dist\ffprobe.exe'
    if (Test-Path -LiteralPath $dist) {
        return [IO.Path]::GetFullPath($dist)
    }
    $onPath = Get-Command ffprobe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) {
        Write-Warning "Bundling ffprobe from PATH ($($onPath.Source)); the pinned build should provide it beside ffmpeg.exe."
        return $onPath.Source
    }
    throw ('ffprobe.exe was not found. It must ship beside ffmpeg.exe: pass -FfprobePath, set ' +
        'FFMPEG_BIN, or put it at dist\ffprobe.exe.')
}

# The licence text is part of the payload: the bundled binary is a GPL build. Prefer the
# distribution's own LICENSE.txt, then the canonical GPLv3 text the repository ships.
function Resolve-FfmpegLicence {
    $candidates = @()
    if ($env:FFMPEG_LICENSE) { $candidates += $env:FFMPEG_LICENSE }
    $candidates += @(
        (Join-Path $RepoRoot 'dist\ffmpeg\LICENSE.txt'),
        (Join-Path $RepoRoot 'licenses\GPL-3.0-only.txt')
    )
    $licence = Get-FirstExistingPath $candidates
    if (-not $licence) {
        throw ('The FFmpeg licence text was not found. Set FFMPEG_LICENSE, put LICENSE.txt at ' +
            'dist\ffmpeg\LICENSE.txt, or keep licenses\GPL-3.0-only.txt in the repository.')
    }
    if ((Get-Item -LiteralPath $licence).Length -lt 1000) {
        throw "The FFmpeg licence text is truncated: $licence"
    }
    if ((Get-Content -LiteralPath $licence -Raw) -notmatch 'GNU GENERAL PUBLIC LICENSE') {
        throw "Unexpected FFmpeg licence text (not the GPL): $licence"
    }
    return $licence
}

# wry/webview2-com-sys links the WebView2 loader either statically or through
# WebView2Loader.dll. The historic dist always shipped the DLL, which is harmless when the
# loader is static; keep that policy so a build configured the other way still works.
function Resolve-WebView2Loader {
    param([Parameter(Mandatory)][string]$TargetDir)
    $candidates = @(
        (Join-Path $TargetDir 'WebView2Loader.dll'),
        (Join-Path $RepoRoot 'dist\WebView2Loader.dll')
    )
    $found = Get-FirstExistingPath $candidates
    if ($found) {
        return $found
    }
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $registry = Join-Path $cargoHome 'registry\src'
    if (Test-Path -LiteralPath $registry) {
        $match = Get-ChildItem -LiteralPath $registry -Recurse -File -Filter 'WebView2Loader.dll' `
                    -ErrorAction SilentlyContinue |
            Where-Object { $_.Directory.Name -eq 'x64' } |
            Select-Object -First 1
        if ($match) {
            return $match.FullName
        }
    }
    throw ('WebView2Loader.dll (x64) was not found. It comes from the webview2-com-sys crate ' +
        'that wry builds; run cargo build --release -p ferrous, or put the x64 loader at ' +
        'dist\WebView2Loader.dll.')
}

# The workspace version is the package version. app/build.rs embeds it in the exe's version
# resource, so the staged binary is cross-checked against it (there is no `--version` flag).
function Get-WorkspaceVersion {
    $cargoToml = Join-Path $RepoRoot 'Cargo.toml'
    Assert-PathExists $cargoToml 'Cargo.toml'
    $text = Get-Content -LiteralPath $cargoToml -Raw
    $section = [regex]::Match($text, '(?ms)^\[workspace\.package\]\s*(.*?)(?=^\[|\z)')
    if ($section.Success) {
        $match = [regex]::Match($section.Groups[1].Value, '(?m)^version\s*=\s*"([^"]+)"')
        if ($match.Success) {
            return $match.Groups[1].Value
        }
    }
    $match = [regex]::Match($text, '(?m)^version\s*=\s*"([^"]+)"')
    if ($match.Success) {
        return $match.Groups[1].Value
    }
    throw "Could not read the workspace version from $cargoToml."
}

function Copy-StagedFile {
    param(
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$StagingRoot,
        [Parameter(Mandatory)][string]$RelativePath,
        [Parameter(Mandatory)][string]$Description
    )
    Assert-PathExists $Source $Description
    # A WinGet (or Store) install puts ffmpeg.exe behind a reparse point: `Get-Item` reports the
    # *link's* length (0), and `Copy-Item` is version-dependent about whether it copies the link or
    # the file it points at. Resolve it first, so a normal `winget install ffmpeg` packages.
    $item = Get-Item -LiteralPath $Source -Force
    if ($item.LinkTarget) {
        $resolved = (Get-Item -LiteralPath $item.LinkTarget -Force).FullName
        $item = Get-Item -LiteralPath $resolved -Force
        $Source = $resolved
    }
    if ($item.PSIsContainer) {
        throw "$Description is a directory, not a file: $Source"
    }
    if ($item.Length -eq 0) {
        throw "$Description is empty: $Source"
    }
    $destination = Join-Path $StagingRoot ($RelativePath -replace '/', '\')
    $parent = Split-Path -Parent $destination
    New-Item -ItemType Directory -Force -Path $parent | Out-Null
    Copy-Item -LiteralPath $Source -Destination $destination -Force
}

function Assert-StagedFile {
    param(
        [Parameter(Mandatory)][string]$StagingRoot,
        [Parameter(Mandatory)][string]$RelativePath,
        [Parameter(Mandatory)][string]$Description
    )
    $path = Join-Path $StagingRoot ($RelativePath -replace '/', '\')
    if (-not (Test-Path -LiteralPath $path)) {
        throw "$Description is missing from the staged package: $path"
    }
    if ((Get-Item -LiteralPath $path).PSIsContainer) {
        throw "$Description is a directory in the staged package: $path"
    }
    if ((Get-Item -LiteralPath $path).Length -eq 0) {
        throw "$Description is empty in the staged package: $path"
    }
}

function Write-PortableReadme {
    param(
        [Parameter(Mandatory)][string]$StagingRoot,
        [Parameter(Mandatory)][string]$Version
    )
    $text = @"
Ferrous Studio $Version - portable (win64)
$('=' * 46)

This folder is a portable install. Extract it anywhere you can write (for example
D:\FerrousStudio) and run ferrous.exe. There is no installer and nothing is written
to Program Files.

What is here
  ferrous.exe               the application (window title "Ferrous Studio")
  ffmpeg.exe, ffprobe.exe   the bundled GPL FFmpeg build (see licenses\)
  ferrous-obs-host.exe      helper for OBS plugin sources (uses your OBS install)
  ferrous_vcam.dll          virtual-camera source; installed from Settings when wanted
  WebView2Loader.dll        loader for the browser docks (WebView2 runtime ships with Win11)
  plugins\                  the example plugin
  licenses\                 licences and corresponding-source offers

FFmpeg
  The app uses the ffmpeg.exe beside ferrous.exe. Settings > Advanced > FFmpeg path can
  point at another build; leave it empty to use the bundled one, then the one on PATH.

Settings
  Settings, scenes, profiles, logs and caches live in %APPDATA%\Ferrous Studio. Set
  FERROUS_CONFIG_DIR to keep them beside this folder for a fully portable install:

      set FERROUS_CONFIG_DIR=%~dp0config
      ferrous.exe

Requirements
  Windows 10 1903+ or Windows 11, x64. No Visual C++ Redistributable is needed (the C
  runtime is linked into the exe). A GPU is optional: libx264 records on the CPU; NVENC,
  AMF, Quick Sync and the D3D12/Vulkan encoders need a supporting driver. OBS plugin
  sources need OBS Studio installed. Browser docks need the WebView2 runtime.

Licence
  Ferrous Studio is GPL-3.0-or-later: see LICENSE and THIRD-PARTY-NOTICES.md. FFmpeg is
  a separate GPL-3.0-only program: see licenses\ffmpeg-LICENSE.txt and
  licenses\FFmpeg-SOURCE.txt. The vendored egui crates are MIT OR Apache-2.0: see
  licenses\egui-*.

Uninstall
  Close the app and delete this folder. Delete %APPDATA%\Ferrous Studio too if you also
  want to remove your settings, scenes and profiles.
"@
    $path = Join-Path $StagingRoot 'README.txt'
    Set-Content -LiteralPath $path -Value $text -Encoding UTF8
}

# A packaged payload must not quietly pick up files from a foreign shell. These are the things a
# careless copy from target\release or from an old Qt package would add and the egui app never
# loads (docs/PACKAGING.md; the Qt ABI DLLs are gone from this tree).
function Assert-PayloadAudit {
    param([Parameter(Mandatory)][string]$StagingRoot)
    $files = @(Get-ChildItem -LiteralPath $StagingRoot -Recurse -File -ErrorAction SilentlyContinue)
    $forbidden = @()
    foreach ($file in $files) {
        $relative = $file.FullName.Substring($StagingRoot.Length).TrimStart('\')
        if ($file.Name -match '^ferrous_qt\.exe$' -or
            $file.Name -match '_ffi\.dll$' -or
            $file.Name -match '^kddockwidgets.*\.dll$' -or
            $file.Name -match '^Qt6.*\.dll$' -or
            $file.Extension -in @('.pdb', '.lib', '.exp', '.ilk')) {
            $forbidden += $relative
        }
    }
    if ($forbidden.Count -gt 0) {
        throw ("The staged payload includes files the classic app does not load:`n  - " +
            ($forbidden -join "`n  - "))
    }
}

function Get-TreeSnapshot {
    param([Parameter(Mandatory)][string]$Root)
    if (-not (Test-Path -LiteralPath $Root)) {
        return @()
    }
    return @(Get-ChildItem -LiteralPath $Root -Recurse -Force -File -ErrorAction SilentlyContinue |
        ForEach-Object {
            [pscustomobject]@{
                Path  = $_.FullName.Substring($Root.Length).TrimStart('\')
                Bytes = $_.Length
                Stamp = $_.LastWriteTimeUtc.Ticks
            }
        } | Sort-Object Path)
}

function Compare-TreeSnapshot {
    param(
        [object[]]$Before,
        [object[]]$After
    )
    $beforeKeys = @($Before | ForEach-Object { '{0}|{1}|{2}' -f $_.Path, $_.Bytes, $_.Stamp })
    $afterKeys = @($After | ForEach-Object { '{0}|{1}|{2}' -f $_.Path, $_.Bytes, $_.Stamp })
    return @(Compare-Object -ReferenceObject $beforeKeys -DifferenceObject $afterKeys |
        ForEach-Object { '{0} {1}' -f $_.SideIndicator, $_.InputObject })
}

# ---------------------------------------------------------------------------
# Extract the zip, launch it from a throwaway profile, prove FFmpeg is found, close it
# ---------------------------------------------------------------------------

function Invoke-PackagedLaunchCheck {
    param(
        [Parameter(Mandatory)][string]$ZipPath,
        [Parameter(Mandatory)][string]$EvidenceDir
    )

    $tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('ferrous-app-verify-' + [guid]::NewGuid().ToString('N'))
    $extractDir = Join-Path $tempRoot 'extract'
    $configDir = Join-Path $tempRoot 'config'
    $workDir = Join-Path $tempRoot 'work'
    $tempDir = Join-Path $tempRoot 'temp'
    $profileDir = Join-Path $tempRoot 'profile'
    $stdoutPath = Join-Path $tempRoot 'stdout.log'
    $stderrPath = Join-Path $tempRoot 'stderr.log'

    New-Item -ItemType Directory -Force -Path $extractDir, $configDir, $workDir, $tempDir, $profileDir | Out-Null
    New-Item -ItemType Directory -Force -Path $EvidenceDir | Out-Null

    Write-Host "  extracting $(Split-Path -Leaf $ZipPath) to $extractDir"
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($ZipPath, $extractDir)

    $exe = Join-Path $extractDir 'ferrous.exe'
    $ffmpeg = Join-Path $extractDir 'ffmpeg.exe'
    Assert-PathExists $exe 'ferrous.exe in the extracted package'
    Assert-PathExists $ffmpeg 'ffmpeg.exe in the extracted package'

    # A quarantined or truncated binary reads as "not found" at record time; prove the copy runs.
    $ffmpegCheck = & $ffmpeg -hide_banner -version 2>&1 | Select-Object -First 1
    if ($LASTEXITCODE -ne 0 -or -not $ffmpegCheck) {
        throw "The packaged ffmpeg.exe did not run (exit $LASTEXITCODE): $ffmpegCheck"
    }

    $extractBefore = Get-TreeSnapshot $extractDir
    $realAppData = $env:APPDATA
    $realLocalAppData = $env:LOCALAPPDATA
    $profileRoots = @(
        (Join-Path $realAppData 'Ferrous Studio'),
        (Join-Path $realLocalAppData 'Ferrous Studio'),
        (Join-Path $realLocalAppData 'ferrous')
    )
    $profilesBefore = @{}
    foreach ($root in $profileRoots) {
        $profilesBefore[$root] = Get-TreeSnapshot $root
    }

    $envNames = @('APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP', 'FERROUS_CONFIG_DIR',
        'FERROUS_STARTUP_LOG', 'FERROUS_OBS_HOST', 'FERROUS_OBS_DIR',
        'FERROUS_VCAM_DLL', 'RUST_BACKTRACE')
    $saved = @{}
    foreach ($name in $envNames) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
    }

    $process = $null
    $ffmpegHits = New-Object System.Collections.Generic.List[string]
    try {
        # Everything the app can discover as writable points inside tempRoot. The real
        # %APPDATA%/%LOCALAPPDATA% are not shown to the process at all, and are checked
        # afterwards to prove no file leaked into them.
        Set-Item -Path Env:APPDATA -Value (Join-Path $profileDir 'AppData\Roaming')
        Set-Item -Path Env:LOCALAPPDATA -Value (Join-Path $profileDir 'AppData\Local')
        Set-Item -Path Env:TEMP -Value $tempDir
        Set-Item -Path Env:TMP -Value $tempDir
        Set-Item -Path Env:FERROUS_CONFIG_DIR -Value $configDir
        Set-Item -Path Env:FERROUS_STARTUP_LOG -Value '1'
        Remove-Item Env:FERROUS_OBS_HOST -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_OBS_DIR -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_VCAM_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:RUST_BACKTRACE -ErrorAction SilentlyContinue

        $process = Start-Process -FilePath $exe -WorkingDirectory $workDir `
            -RedirectStandardOutput $stdoutPath -RedirectStandardError $stderrPath -PassThru

        # The engine probes the located FFmpeg at startup (probe_async), which spawns
        # ffmpeg.exe children of this process. Their path is direct evidence that the app
        # resolved the *bundled* binary, not one on PATH. Collect them while waiting for the
        # window too: a fast probe must not finish between two polls.
        $collectFfmpeg = {
            foreach ($child in @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" `
                        -ErrorAction SilentlyContinue)) {
                if ($child.ParentProcessId -eq $process.Id -and $child.ExecutablePath) {
                    if (-not $ffmpegHits.Contains($child.ExecutablePath)) {
                        $ffmpegHits.Add($child.ExecutablePath)
                    }
                }
            }
        }

        # The window title is the user-visible proof the shell came up.
        $titleDeadline = (Get-Date).AddSeconds(120)
        $title = ''
        while ((Get-Date) -lt $titleDeadline) {
            if ($process.HasExited) {
                $tail = @(Get-Content -LiteralPath $stderrPath -Tail 20 -ErrorAction SilentlyContinue) -join [Environment]::NewLine
                throw ("Packaged ferrous.exe exited before showing its window " +
                    "(exit code $($process.ExitCode)). Stderr tail:`n$tail")
            }
            & $collectFfmpeg
            $process.Refresh()
            if ($process.MainWindowTitle -eq 'Ferrous Studio') {
                $title = $process.MainWindowTitle
                break
            }
            Start-Sleep -Milliseconds 200
        }
        if ($title -ne 'Ferrous Studio') {
            throw 'ferrous.exe did not show the "Ferrous Studio" window within 120 s.'
        }
        Write-Host "  window: $title (pid $($process.Id))"

        $probeDeadline = (Get-Date).AddSeconds(45)
        while ($ffmpegHits.Count -eq 0 -and (Get-Date) -lt $probeDeadline) {
            & $collectFfmpeg
            if ($ffmpegHits.Count -gt 0) { break }
            Start-Sleep -Milliseconds 150
        }
        if ($ffmpegHits.Count -eq 0) {
            throw ('No ffmpeg.exe child of the packaged app was observed: the app did not start ' +
                'its encoder probe, so FFmpeg was not found.')
        }
        $expectedFfmpeg = [IO.Path]::GetFullPath($ffmpeg)
        $matched = $false
        foreach ($hit in $ffmpegHits) {
            Write-Host "  ffmpeg child: $hit"
            if ([string]::Equals([IO.Path]::GetFullPath($hit), $expectedFfmpeg,
                    [StringComparison]::OrdinalIgnoreCase)) {
                $matched = $true
            }
        }
        if (-not $matched) {
            throw ("The app ran FFmpeg from outside the package (expected $expectedFfmpeg).")
        }

        # The startup log is in the throwaway config dir (release builds log to a file).
        $logPath = Join-Path $configDir 'ferrous-studio.log'
        $logDeadline = (Get-Date).AddSeconds(20)
        $log = ''
        while ((Get-Date) -lt $logDeadline) {
            if (Test-Path -LiteralPath $logPath) {
                $log = Get-Content -LiteralPath $logPath -Raw -ErrorAction SilentlyContinue
                if ($log -match '\[startup\]') { break }
            }
            Start-Sleep -Milliseconds 200
        }
        if (-not $log -or $log -notmatch '\[startup\]') {
            throw "The packaged app did not write a startup line to $logPath"
        }
        Write-Host "  startup log: $logPath"

        # Graceful close: WM_CLOSE, then wait. Never a broad process kill.
        $closed = $process.CloseMainWindow()
        if (-not $closed) {
            throw 'CloseMainWindow() failed: the packaged window did not accept WM_CLOSE.'
        }
        if (-not $process.WaitForExit(30000)) {
            throw 'ferrous.exe did not exit within 30 s of a graceful close request.'
        }
        Write-Host "  closed gracefully (exit code $($process.ExitCode))"

        $extractAfter = Get-TreeSnapshot $extractDir
        $extractDiff = Compare-TreeSnapshot -Before $extractBefore -After $extractAfter
        if ($extractDiff.Count -gt 0) {
            throw ("The app wrote into its own package folder:`n  - " + ($extractDiff -join "`n  - "))
        }
        foreach ($root in $profileRoots) {
            $after = Get-TreeSnapshot $root
            $diff = Compare-TreeSnapshot -Before $profilesBefore[$root] -After $after
            if ($diff.Count -gt 0) {
                throw ("The app wrote into the real user profile ($root):`n  - " +
                    ($diff -join "`n  - "))
            }
        }

        $configFiles = @(Get-ChildItem -LiteralPath $tempRoot -Recurse -Force -File -ErrorAction SilentlyContinue |
            ForEach-Object { $_.FullName.Substring($tempRoot.Length).TrimStart('\') } | Sort-Object)
        $profileFiles = @(Get-ChildItem -LiteralPath (Join-Path $profileDir 'AppData') -Recurse -Force -File `
                -ErrorAction SilentlyContinue |
            ForEach-Object { $_.FullName.Substring($tempRoot.Length).TrimStart('\') } | Sort-Object)

        $summary = @(
            "zip=$ZipPath",
            "extract=$extractDir",
            "pid=$($process.Id)",
            "window=$title",
            "ffmpeg_version=$ffmpegCheck",
            "ffmpeg_children=$($ffmpegHits -join '; ')",
            "started_from=$extractDir",
            "config_dir=$configDir",
            "package_tree_unchanged=true",
            "real_profile_unchanged=true",
            'result=extracted, launched, showed the window, ran the bundled FFmpeg, closed gracefully'
        )
        Set-Content -LiteralPath (Join-Path $EvidenceDir 'launch-summary.txt') -Value $summary
        Set-Content -LiteralPath (Join-Path $EvidenceDir 'temp-files.txt') -Value $configFiles
        Set-Content -LiteralPath (Join-Path $EvidenceDir 'profile-files.txt') -Value $profileFiles
        if (Test-Path -LiteralPath $logPath) {
            Copy-Item -LiteralPath $logPath -Destination (Join-Path $EvidenceDir 'ferrous-studio.log') -Force
        }
        if (Test-Path -LiteralPath $stderrPath) {
            Copy-Item -LiteralPath $stderrPath -Destination (Join-Path $EvidenceDir 'launch-stderr.log') -Force
        }
        if (Test-Path -LiteralPath $stdoutPath) {
            Copy-Item -LiteralPath $stdoutPath -Destination (Join-Path $EvidenceDir 'launch-stdout.log') -Force
        }

        return [pscustomobject]@{
            Pid = $process.Id
            WindowTitle = $title
            Ffmpeg = ($ffmpegHits | Select-Object -First 1)
            Evidence = $EvidenceDir
        }
    } finally {
        if ($process -and -not $process.HasExited) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
            Wait-Process -Id $process.Id -Timeout 10 -ErrorAction SilentlyContinue
        }
        foreach ($name in $envNames) {
            $value = $saved[$name]
            if ($null -eq $value) {
                Remove-Item "Env:$name" -ErrorAction SilentlyContinue
            } else {
                Set-Item -Path "Env:$name" -Value $value
            }
        }
        for ($attempt = 0; $attempt -lt 8 -and (Test-Path -LiteralPath $tempRoot); $attempt++) {
            if ($attempt -gt 0) { Start-Sleep -Milliseconds 250 }
            Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $tempRoot) {
            Write-Warning "Could not remove the temporary verification directory: $tempRoot"
        }
    }
}

# ---------------------------------------------------------------------------
# Resolve paths and guard the shipping trees
# ---------------------------------------------------------------------------

$OutputDir = Resolve-FullPath $OutputDir
$StagingRoot = Resolve-FullPath $StagingDir
$TargetDir = Resolve-FullPath $TargetDir

foreach ($shipping in @('release')) {
    $shippingPath = Resolve-FullPath $shipping
    if (Test-PathUnder $OutputDir $shippingPath) {
        throw "Refusing to write the app package into the '$shipping' tree: $OutputDir"
    }
    if (Test-PathUnder $StagingRoot $shippingPath) {
        throw "Refusing to use a staging directory inside the '$shipping' tree: $StagingRoot"
    }
}
foreach ($distTree in @('dist', 'dist-redist')) {
    $path = Resolve-FullPath $distTree
    if (Test-PathUnder $StagingRoot $path) {
        throw "Refusing to use a staging directory inside '$distTree': $StagingRoot"
    }
}
if ($OutputDir -eq $RepoRoot -or $StagingRoot -eq $RepoRoot) {
    throw 'Refusing to use the repository root as an output or staging directory.'
}

$Version = Get-WorkspaceVersion
$PackageName = "FerrousStudio-$Version-portable-win64"
$Staging = Join-Path $StagingRoot $PackageName
$ZipName = "$PackageName.zip"
$FinalZip = Join-Path $OutputDir $ZipName
$SumsPath = Join-Path $OutputDir 'SHA256SUMS'
$ZipTemp = Join-Path $StagingRoot $ZipName
$EvidenceDir = Join-Path $StagingRoot 'verify-app'

# Refuse before building or staging anything: a release that would overwrite an artefact is
# stopped while the old files are still intact.
if (-not $Force) {
    foreach ($existing in @($FinalZip, $SumsPath, $ZipTemp)) {
        if (Test-Path -LiteralPath $existing) {
            throw "Refusing to overwrite $existing. Re-run with -Force to replace it."
        }
    }
    if (Test-Path -LiteralPath $Staging) {
        throw "Refusing to reuse the existing staging directory $Staging. Re-run with -Force to replace it."
    }
}

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------

if (-not $SkipBuild) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'cargo is not on PATH; install Rust or pass -SkipBuild with an existing target\release.'
    }
    Write-Step 'Building ferrous and its three payload helpers'
    & cargo build --release --locked -p ferrous -p ferrous-vcam-source -p ferrous-obs-host `
        -p ferrous-example-plugin
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE."
    }
} else {
    Write-Step 'Using the existing target\release output (-SkipBuild)'
}

# ---------------------------------------------------------------------------
# Resolve every payload source before the staging folder is created
# ---------------------------------------------------------------------------

$exeSource = Join-Path $TargetDir 'ferrous.exe'
$vcamSource = Join-Path $TargetDir 'ferrous_vcam_source.dll'
$obsHostSource = Join-Path $TargetDir 'ferrous-obs-host.exe'
$examplePluginSource = Join-Path $TargetDir 'ferrous_example_plugin.dll'

Assert-PathExists $exeSource 'ferrous.exe (build it, or drop -SkipBuild)'
Assert-PathExists $obsHostSource 'ferrous-obs-host.exe (cargo build -p ferrous-obs-host)'
Assert-PathExists $vcamSource 'ferrous_vcam_source.dll (cargo build -p ferrous-vcam-source)'
Assert-PathExists $examplePluginSource 'ferrous_example_plugin.dll (cargo build -p ferrous-example-plugin)'

$fileVersion = (Get-Item -LiteralPath $exeSource).VersionInfo.FileVersion
# FileVersion may report three or four parts ("1.2.0" or "1.2.0.0"); accept either form of the
# workspace version. Stripping a trailing ".0" alone would mangle "1.2.0" into "1.2".
$fileVersionBase = ($fileVersion -replace '\.0$', '')
if ($fileVersion -ne $Version -and $fileVersionBase -ne $Version) {
    throw ("The built ferrous.exe reports version '$fileVersion' but Cargo.toml's workspace " +
        "version is '$Version'. Rebuild before packaging (drop -SkipBuild).")
}

$ffmpegExe = Resolve-Ffmpeg $FfmpegPath
$ffprobeExe = Resolve-Ffprobe $FfprobePath -FfmpegExe $ffmpegExe
$ffmpegLicence = Resolve-FfmpegLicence
$webView2Loader = Resolve-WebView2Loader -TargetDir $TargetDir

$licenceSources = [ordered]@{
    'LICENSE'                               = (Join-Path $RepoRoot 'LICENSE')
    'THIRD-PARTY-NOTICES.md'                = (Join-Path $RepoRoot 'THIRD-PARTY-NOTICES.md')
    'licenses/egui-LICENSE-MIT'             = (Join-Path $RepoRoot 'vendor\egui\LICENSE-MIT')
    'licenses/egui-LICENSE-APACHE'          = (Join-Path $RepoRoot 'vendor\egui\LICENSE-APACHE')
    'licenses/egui-FERROUS-PATCH.md'        = (Join-Path $RepoRoot 'vendor\egui\FERROUS-PATCH.md')
    'licenses/egui-winit-LICENSE-MIT'       = (Join-Path $RepoRoot 'vendor\egui-winit\LICENSE-MIT')
    'licenses/egui-winit-LICENSE-APACHE'    = (Join-Path $RepoRoot 'vendor\egui-winit\LICENSE-APACHE')
    'licenses/egui-winit-FERROUS-PATCH.md'  = (Join-Path $RepoRoot 'vendor\egui-winit\FERROUS-PATCH.md')
    'licenses/egui-wgpu-LICENSE-MIT'        = (Join-Path $RepoRoot 'vendor\egui-wgpu\LICENSE-MIT')
    'licenses/egui-wgpu-LICENSE-APACHE'     = (Join-Path $RepoRoot 'vendor\egui-wgpu\LICENSE-APACHE')
    'licenses/egui-wgpu-FERROUS-PATCH.md'   = (Join-Path $RepoRoot 'vendor\egui-wgpu\FERROUS-PATCH.md')
    'licenses/ffmpeg-LICENSE.txt'           = $ffmpegLicence
    'licenses/FFmpeg-SOURCE.txt'            = (Join-Path $RepoRoot 'installer\licenses\FFmpeg-SOURCE.txt')
    'licenses/Ferrous-SOURCE.md'            = (Join-Path $RepoRoot 'installer\licenses\Ferrous-SOURCE.md')
    'licenses/WebView2-LICENSE.txt'         = (Join-Path $RepoRoot 'installer\licenses\WebView2-LICENSE.txt')
    'licenses/WebView2-NOTICE.txt'          = (Join-Path $RepoRoot 'installer\licenses\WebView2-NOTICE.txt')
}
foreach ($entry in $licenceSources.GetEnumerator()) {
    Assert-PathExists $entry.Value "licence '$($entry.Key)' source"
    if ((Get-Item -LiteralPath $entry.Value).Length -eq 0) {
        throw "Licence source is empty: $($entry.Value)"
    }
}

# ---------------------------------------------------------------------------
# Stage
# ---------------------------------------------------------------------------

if (Test-Path -LiteralPath $Staging) {
    Write-Step "Removing previous staging folder $Staging"
    Remove-Item -LiteralPath $Staging -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $Staging | Out-Null
New-Item -ItemType Directory -Force -Path $StagingRoot | Out-Null
if (Test-Path -LiteralPath $EvidenceDir) {
    Remove-Item -LiteralPath $EvidenceDir -Recurse -Force
}

Write-Step 'Staging the classic-app payload'
Copy-StagedFile $exeSource $Staging 'ferrous.exe' 'ferrous.exe'
Copy-StagedFile $ffmpegExe $Staging 'ffmpeg.exe' 'ffmpeg.exe'
Copy-StagedFile $ffprobeExe $Staging 'ffprobe.exe' 'ffprobe.exe'
Copy-StagedFile $obsHostSource $Staging 'ferrous-obs-host.exe' 'ferrous-obs-host.exe'
# The app looks for ferrous_vcam.dll beside itself and registers it on request
# (app/src/app.rs); CI renames the cdylib because Windows loads it by that name.
Copy-StagedFile $vcamSource $Staging 'ferrous_vcam.dll' 'ferrous_vcam_source.dll -> ferrous_vcam.dll'
Copy-StagedFile $webView2Loader $Staging 'WebView2Loader.dll' 'WebView2Loader.dll'
Copy-StagedFile $examplePluginSource $Staging 'plugins/ferrous_example_plugin.dll' 'ferrous_example_plugin.dll'
foreach ($entry in $licenceSources.GetEnumerator()) {
    Copy-StagedFile $entry.Value $Staging $entry.Key "licence '$($entry.Key)'"
}
Write-PortableReadme -StagingRoot $Staging -Version $Version

$stagedPayload = @(
    'ferrous.exe', 'ffmpeg.exe', 'ffprobe.exe', 'ferrous-obs-host.exe', 'ferrous_vcam.dll',
    'WebView2Loader.dll', 'plugins/ferrous_example_plugin.dll', 'README.txt'
) + @($licenceSources.Keys)
foreach ($relative in $stagedPayload) {
    Assert-StagedFile $Staging $relative $relative
}
Assert-PayloadAudit $Staging

# The staged FFmpeg must run before the package is built around it.
# Read the whole output first: piping into `Select-Object -First 1` stops the pipeline early, which
# aborts the native command and leaves $LASTEXITCODE unset - so the check failed on a working binary.
$ffmpegOutput = & (Join-Path $Staging 'ffmpeg.exe') -hide_banner -version 2>&1
$ffmpegExit = $LASTEXITCODE
$ffmpegCheck = @($ffmpegOutput) | Select-Object -First 1
if ($ffmpegExit -ne 0 -or -not $ffmpegCheck) {
    throw "The staged ffmpeg.exe did not run (exit $ffmpegExit): $ffmpegCheck"
}

# ---------------------------------------------------------------------------
# Optional self-signed signing (docs/SIGNING.md)
# ---------------------------------------------------------------------------

$signSummary = 'no (unsigned build)'
if ($Sign -and -not $SkipSign) {
    Write-Step 'Signing the staged payload (self-signed Authenticode)'
    $signScript = Join-Path $PSScriptRoot 'ferrous-sign.ps1'
    Assert-PathExists $signScript 'tools/ferrous-sign.ps1'

    $signTargets = @(
        (Join-Path $Staging 'ferrous.exe'),
        (Join-Path $Staging 'ferrous-obs-host.exe'),
        (Join-Path $Staging 'ferrous_vcam.dll')
    ) + @(Get-ChildItem -LiteralPath (Join-Path $Staging 'plugins') -File -Filter '*.dll' |
            Sort-Object Name | ForEach-Object { $_.FullName })

    $signParams = @{
        Mode         = 'Sign'
        Path         = $signTargets
        TimestampUrl = $TimestampUrl
    }
    if ($SignThumbprint) { $signParams.Thumbprint = $SignThumbprint }
    if ($SignAllowUntrusted) { $signParams.AllowUntrustedChain = $true }

    & $signScript @signParams
    if ($LASTEXITCODE -ne 0) {
        throw ("Signing the staged payload failed (exit $LASTEXITCODE). See docs/SIGNING.md; " +
            'run tools\ferrous-sign.ps1 Verify for the per-file reason.')
    }
    $signSummary = 'yes (self-signed; docs/SIGNING.md)'
}

# ---------------------------------------------------------------------------
# Zip (in the staging area; nothing lands in OutputDir until it has been launched)
# ---------------------------------------------------------------------------

Write-Step "Zipping the staged payload"
if (Test-Path -LiteralPath $ZipTemp) {
    Remove-Item -LiteralPath $ZipTemp -Force
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory(
    $Staging, $ZipTemp, [IO.Compression.CompressionLevel]::Optimal, $false)
if (-not (Test-Path -LiteralPath $ZipTemp)) {
    throw "Zip creation did not produce $ZipTemp"
}

# ---------------------------------------------------------------------------
# Extract-and-run verification (the zip is the thing being tested)
# ---------------------------------------------------------------------------

Write-Step 'Extracting the zip and launching it from a temporary clean profile'
$launch = Invoke-PackagedLaunchCheck -ZipPath $ZipTemp -EvidenceDir $EvidenceDir
Write-Host "  window      : $($launch.WindowTitle)"
Write-Host "  ffmpeg used : $($launch.Ffmpeg)"
Write-Host "  evidence    : $($launch.Evidence)"

# ---------------------------------------------------------------------------
# Publish the verified artefact
# ---------------------------------------------------------------------------

New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
if (Test-Path -LiteralPath $FinalZip) {
    if (-not $Force) {
        throw "Refusing to overwrite $FinalZip (created while packaging). Re-run with -Force."
    }
    Remove-Item -LiteralPath $FinalZip -Force
}
Move-Item -LiteralPath $ZipTemp -Destination $FinalZip

$zipHash = Get-Sha256 $FinalZip
$sumsTemp = Join-Path $OutputDir ('.SHA256SUMS-' + [guid]::NewGuid().ToString('N') + '.tmp')
# LF so `sha256sum -c SHA256SUMS` works on Linux/macOS as well as Windows.
Set-Content -LiteralPath $sumsTemp -Value ("$zipHash  $ZipName`n") -NoNewline -Encoding ASCII
if (Test-Path -LiteralPath $SumsPath) {
    if (-not $Force) {
        Remove-Item -LiteralPath $sumsTemp -Force -ErrorAction SilentlyContinue
        throw "Refusing to overwrite $SumsPath. Re-run with -Force to replace it."
    }
    Remove-Item -LiteralPath $SumsPath -Force
}
Move-Item -LiteralPath $sumsTemp -Destination $SumsPath

$zipSize = (Get-Item -LiteralPath $FinalZip).Length
$sumsSize = (Get-Item -LiteralPath $SumsPath).Length
$totalSize = $zipSize + $sumsSize
$folderSize = (Get-ChildItem -LiteralPath $Staging -Recurse -File |
    Measure-Object -Property Length -Sum).Sum

Write-Host ''
Write-Host 'Classic app package ready' -ForegroundColor Green
Write-Host "  version      : $Version (Cargo.toml [workspace.package].version; ferrous.exe FileVersion $fileVersion)"
Write-Host "  staged folder: $Staging"
Write-Host ('  staged size  : {0:N1} MB' -f ($folderSize / 1MB))
Write-Host "  zip          : $FinalZip"
Write-Host ('  zip size     : {0:N1} MB' -f ($zipSize / 1MB))
Write-Host "  zip SHA-256  : $zipHash"
Write-Host "  sums         : $SumsPath"
Write-Host ('  sums size    : {0} bytes, SHA-256 {1}' -f $sumsSize, (Get-Sha256 $SumsPath))
Write-Host ('  total size   : {0:N1} MB (zip + SHA256SUMS)' -f ($totalSize / 1MB))
Write-Host "  verify       : $EvidenceDir (extracted, launched, window + bundled FFmpeg observed, closed)"
Write-Host "  signed       : $signSummary"
if ($Sign) {
    Write-Host '  note         : self-signed Authenticode is tamper evidence, not SmartScreen reputation.'
}
Write-Host ''
Write-Host 'The zip was extracted and run from a temporary profile before this report.'
Write-Host 'A clean-VM install is still unproven; see docs/PACKAGING.md for the checklist.'
