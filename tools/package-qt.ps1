#requires -Version 5.1
<#
.SYNOPSIS
    Build, deploy and smoke-test the Qt Quick shell as a self-contained folder + zip.

.DESCRIPTION
    Produces a runnable Qt shell package without touching the shipping egui
    dist/, dist-redist/ or release/ trees. The step is deliberately local and
    repeatable: build ui-qt with the documented CMake/Ninja setup, run
    windeployqt, stage the pieces windeployqt does not know about (KDDockWidgets
    runtime + QML module, ferrous_ffi.dll, the TikTok, VST3, auto-tune,
    config, OBS import, pre-flight, diagnostics, migration, multiview and
    vertical FFI DLLs, the virtual camera source, the OBS plugin host,
    licences, notices), launch the staged exe from a temporary
    clean profile, and only then zip the result.

    The Rust FFI DLLs are not built here. Run
    `cargo build --release -p ferrous-ffi -p ferrous-tiktok-ffi -p ferrous-vst3-ffi -p ferrous-autotune-ffi -p ferrous-config-ffi -p ferrous-obsimport-ffi -p ferrous-preflight-ffi -p ferrous-diagnostics-ffi -p ferrous-migrate-ffi -p ferrous-filters-ffi -p ferrous-multiview-ffi -p ferrous-vertical-ffi -p ferrous-hotkeys-ffi -p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi`
    (or use -SkipBuild with an existing ui-qt build) before packaging.
    The virtual camera source and the OBS plugin host are small helper builds
    that no list above covers, so they are built on demand when
    target\release lacks them.

.PARAMETER BuildDir
    ui-qt CMake build directory. Default: ui-qt/build.

.PARAMETER OutputDir
    Package output directory. Default: target/qt-package. Must not be one of the
    shipping dist/, dist-redist/ or release/ directories.

.PARAMETER QtPrefix
    Qt 6 msvc2022_64 prefix. Default: D:\Qt\6.8.3\msvc2022_64.

.PARAMETER KddwInstallPrefix
    KDDockWidgets install prefix containing lib/cmake/KDDockWidgets-qt6.
    Default: D:\build\kddw-install.

.PARAMETER KddwBuildPrefix
    KDDockWidgets build tree containing com/kdab/dockwidgets and bin/.
    Default: D:\build\kddw.

.PARAMETER Configuration
    CMake build type. Default: Release.

.PARAMETER SkipBuild
    Skip CMake configure/build and package the existing build directory. The
    on-demand build of the virtual camera source / OBS plugin host still runs
    when target\release lacks those two artefacts.

.PARAMETER QtLicenseDir
    Optional directory containing the Qt licence texts (LGPL-3.0-only.txt,
    GPL-3.0-only.txt, ...). Used before falling back to the Qt install tree and
    finally gnu.org.

.PARAMETER KddwSourceDir
    Optional KDDockWidgets source tree, used only to find 3RDPARTY.md and a
    combined LICENSE.GPL.txt. Defaults to D:\KDDockWidgets when it exists.

.PARAMETER VcVars
    Optional explicit path to vcvars64.bat. Auto-detected with vswhere otherwise.
#>
[CmdletBinding()]
param(
    [string]$BuildDir = 'ui-qt\build',
    [string]$OutputDir = 'target\qt-package',
    [string]$QtPrefix = 'D:\Qt\6.8.3\msvc2022_64',
    [string]$KddwInstallPrefix = 'D:\build\kddw-install',
    [string]$KddwBuildPrefix = 'D:\build\kddw',
    [ValidateSet('Release', 'RelWithDebInfo', 'Debug', 'MinSizeRel')]
    [string]$Configuration = 'Release',
    [switch]$SkipBuild,
    [string]$QtLicenseDir,
    [string]$KddwSourceDir = 'D:\KDDockWidgets',
    [string]$VcVars,
    # ffmpeg.exe to bundle. Defaults to $env:FFMPEG_BIN (CI's pinned action), then
    # dist\ffmpeg.exe, then PATH. The Qt payload must ship it: without FFmpeg the
    # installed shell can record nothing (docs/FFMPEG-STRATEGY.md, option A).
    [string]$FfmpegPath
)

$ErrorActionPreference = 'Stop'

$RepoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$UiQtDir = Join-Path $RepoRoot 'ui-qt'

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

# The Qt payload ships ffmpeg.exe beside the shell (docs/FFMPEG-STRATEGY.md, option A).
# CI restores the pinned build through .github/actions/ffmpeg and exports FFMPEG_BIN;
# a local run usually has it in dist\. PATH is the last resort and is a warning
# because a PATH build is not the pinned one.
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
        Write-Warning "Bundling FFmpeg from PATH ($($onPath.Source)); the release should use the pinned build (docs/FFMPEG_SOURCE.md)."
        return $onPath.Source
    }
    throw ("ffmpeg.exe was not found. The Qt payload must ship it: pass -FfmpegPath, set FFMPEG_BIN " +
        "(the pinned CI action), or put it at dist\ffmpeg.exe. See docs/FFMPEG-STRATEGY.md.")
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

function Get-FirstExistingPath {
    param([string[]]$Candidates)
    foreach ($candidate in $Candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate)) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    return $null
}

function ConvertTo-NativeArgument {
    param([string]$Value)
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

function Find-VcVars {
    param([string]$ExplicitPath)

    if ($ExplicitPath) {
        $resolved = Resolve-FullPath $ExplicitPath
        if (-not (Test-Path -LiteralPath $resolved)) {
            throw "vcvars64.bat not found: $resolved"
        }
        return $resolved
    }

    $pf = [Environment]::GetEnvironmentVariable('ProgramFiles', 'Process')
    $pf86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)', 'Process')
    $candidates = @(
        (Join-Path $pf 'Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat'),
        (Join-Path $pf 'Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat'),
        (Join-Path $pf 'Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat'),
        (Join-Path $pf 'Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat'),
        (Join-Path $pf86 'Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat'),
        (Join-Path $pf 'Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat')
    )
    $found = Get-FirstExistingPath $candidates
    if ($found) {
        return $found
    }

    $vswhere = Join-Path $pf86 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $vswhere) {
        $installPath = & $vswhere -latest -products * `
            -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
            -property installationPath 2>$null
        if ($LASTEXITCODE -eq 0 -and $installPath) {
            $candidate = Join-Path ($installPath.Trim()) 'VC\Auxiliary\Build\vcvars64.bat'
            if (Test-Path -LiteralPath $candidate) {
                return $candidate
            }
        }
    }

    return $null
}

function Import-VcVarsEnvironment {
    param([Parameter(Mandatory)][string]$VcVarsPath)

    $bat = Join-Path ([IO.Path]::GetTempPath()) ('ferrous-vcvars-' + [guid]::NewGuid().ToString('N') + '.cmd')
    $lines = @(
        '@echo off',
        ('call "{0}" >nul' -f $VcVarsPath),
        'if errorlevel 1 exit /b %errorlevel%',
        'set'
    )
    Set-Content -LiteralPath $bat -Value $lines -Encoding Ascii

    try {
        $environment = & cmd.exe /d /c $bat
        if ($LASTEXITCODE -ne 0) {
            throw "vcvars64.bat failed with exit code $LASTEXITCODE"
        }
        foreach ($line in $environment) {
            if ($line -match '^([^=]+)=(.*)$') {
                $name = $matches[1]
                $value = $matches[2]
                if ($name -and $name -notmatch '^=') {
                    [Environment]::SetEnvironmentVariable($name, $value, 'Process')
                }
            }
        }
    } finally {
        Remove-Item -LiteralPath $bat -Force -ErrorAction SilentlyContinue
    }
}

function Invoke-NativeStep {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [Parameter(Mandatory)][string]$Description
    )
    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Description failed with exit code $LASTEXITCODE"
    }
}

function Find-KddwQmlModule {
    param(
        [Parameter(Mandatory)][string]$BuildPrefix,
        [Parameter(Mandatory)][string]$InstallPrefix
    )

    $candidates = @(
        (Join-Path $BuildPrefix 'com\kdab\dockwidgets'),
        (Join-Path $InstallPrefix 'com\kdab\dockwidgets'),
        (Join-Path $InstallPrefix 'qml\com\kdab\dockwidgets'),
        (Join-Path $InstallPrefix 'share\qml\com\kdab\dockwidgets'),
        (Join-Path $InstallPrefix 'lib\qml\com\kdab\dockwidgets')
    )
    $found = Get-FirstExistingPath $candidates
    if ($found -and (Test-Path -LiteralPath (Join-Path $found 'qmldir'))) {
        return $found
    }

    foreach ($base in @($BuildPrefix, $InstallPrefix)) {
        if (-not (Test-Path -LiteralPath $base)) {
            continue
        }
        $match = Get-ChildItem -LiteralPath $base -Recurse -Directory -Filter 'dockwidgets' `
                    -ErrorAction SilentlyContinue |
            Where-Object {
                (Test-Path -LiteralPath (Join-Path $_.FullName 'qmldir')) -and
                ((Split-Path -Parent $_.FullName | Split-Path -Leaf) -eq 'kdab')
            } |
            Select-Object -First 1
        if ($match) {
            return $match.FullName
        }
    }

    throw ("KDDockWidgets QML module com/kdab/dockwidgets not found. " +
        "Looked under '$BuildPrefix' and '$InstallPrefix'. " +
        'Build/install KDDW with -DKDDockWidgets_QML_MODULE=ON.')
}

function Find-KddwRuntimeDll {
    param(
        [Parameter(Mandatory)][string]$BuildPrefix,
        [Parameter(Mandatory)][string]$InstallPrefix,
        [Parameter(Mandatory)][string]$UiQtBuildDir
    )

    $candidates = @(
        (Join-Path $BuildPrefix 'bin\kddockwidgets-qt62.dll'),
        (Join-Path $InstallPrefix 'bin\kddockwidgets-qt62.dll'),
        (Join-Path $BuildPrefix 'bin\Release\kddockwidgets-qt62.dll'),
        (Join-Path $BuildPrefix 'bin\Debug\kddockwidgets-qt62.dll'),
        (Join-Path $UiQtBuildDir 'kddockwidgets-qt62.dll')
    )
    $found = Get-FirstExistingPath $candidates
    if ($found) {
        return $found
    }

    foreach ($base in @((Join-Path $BuildPrefix 'bin'), (Join-Path $InstallPrefix 'bin'))) {
        if (-not (Test-Path -LiteralPath $base)) {
            continue
        }
        $match = Get-ChildItem -LiteralPath $base -Recurse -File -Filter 'kddockwidgets-qt62.dll' `
                    -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($match) {
            return $match.FullName
        }
    }

    throw "kddockwidgets-qt62.dll not found under '$BuildPrefix' or '$InstallPrefix'."
}

function Copy-QtLicenses {
    param(
        [Parameter(Mandatory)][string]$StagingDir,
        [Parameter(Mandatory)][string]$QtRoot,
        [string]$LicenseDir,
        [Parameter(Mandatory)][string]$KddwInstallRoot
    )

    $outDir = Join-Path $StagingDir 'licenses'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    $qtParent = Split-Path -Parent $QtRoot
    $qtGrandparent = Split-Path -Parent $qtParent
    $searchRoots = @()
    if ($LicenseDir) {
        $searchRoots += (Resolve-FullPath $LicenseDir)
    }
    $searchRoots += @(
        (Join-Path $QtRoot 'LICENSES'),
        (Join-Path $QtRoot 'Licenses'),
        (Join-Path $qtParent 'Licenses'),
        (Join-Path $qtParent 'LICENSES'),
        (Join-Path $qtGrandparent 'Licenses'),
        (Join-Path $qtGrandparent 'LICENSES'),
        (Join-Path $RepoRoot 'licenses')
    )
    $searchRoots = $searchRoots | Select-Object -Unique

    $lgplNames = @('LGPL-3.0-only.txt', 'LGPL-3.0.txt', 'LICENSE.LGPL3', 'LICENSE.LGPLv3')
    $gplNames = @('GPL-3.0-only.txt', 'GPL-3.0.txt', 'LICENSE.GPL3', 'LICENSE.GPLv3')

    $lgplSource = $null
    $gplSource = $null
    foreach ($root in $searchRoots) {
        if (-not $lgplSource) {
            $lgplSource = Get-FirstExistingPath ($lgplNames | ForEach-Object { Join-Path $root $_ })
        }
        if (-not $gplSource) {
            $gplSource = Get-FirstExistingPath ($gplNames | ForEach-Object { Join-Path $root $_ })
        }
    }

    # KDDW's installed LICENSES/ directory has canonical GPL-3.0-only.txt, so a
    # Qt GPL text can still be sourced locally when the Qt package omits it.
    if (-not $gplSource) {
        $gplSource = Get-FirstExistingPath @(
            (Join-Path $KddwInstallRoot 'share\doc\KDDockWidgets-qt6\LICENSES\GPL-3.0-only.txt'),
            (Join-Path $KddwInstallRoot 'LICENSES\GPL-3.0-only.txt')
        )
    }

    $downloads = @{
        'Qt-LGPL-3.0.txt' = @{
            Url = 'https://www.gnu.org/licenses/lgpl-3.0.txt'
            Source = $lgplSource
        }
        'Qt-GPL-3.0.txt' = @{
            Url = 'https://www.gnu.org/licenses/gpl-3.0.txt'
            Source = $gplSource
        }
    }

    foreach ($name in $downloads.Keys) {
        $destination = Join-Path $outDir $name
        $source = $downloads[$name].Source
        if ($source) {
            Copy-Item -LiteralPath $source -Destination $destination -Force
        } else {
            $url = $downloads[$name].Url
            Write-Warning "Qt licence text '$name' is not installed under '$QtRoot'. Downloading $url."
            $temp = Join-Path ([IO.Path]::GetTempPath()) ('ferrous-license-' + [guid]::NewGuid().ToString('N') + '.txt')
            try {
                Invoke-WebRequest -Uri $url -OutFile $temp -UseBasicParsing
                Copy-Item -LiteralPath $temp -Destination $destination -Force
            } catch {
                throw ("Could not obtain '$name'. Put LGPL-3.0-only.txt and " +
                    "GPL-3.0-only.txt in '$QtRoot\LICENSES' or pass -QtLicenseDir. " +
                    "Download failed: $($_.Exception.Message)")
            } finally {
                Remove-Item -LiteralPath $temp -Force -ErrorAction SilentlyContinue
            }
        }

        if (-not (Test-Path -LiteralPath $destination) -or (Get-Item -LiteralPath $destination).Length -lt 1000) {
            throw "Qt licence text is missing or truncated: $destination"
        }
        $text = Get-Content -LiteralPath $destination -Raw
        $expected = if ($name -like '*LGPL*') {
            'GNU LESSER GENERAL PUBLIC LICENSE'
        } else {
            'GNU GENERAL PUBLIC LICENSE'
        }
        if ($text -notmatch [regex]::Escape($expected)) {
            throw "Unexpected Qt licence text in ${destination}; expected $expected."
        }
    }
}

function Copy-KddwLicenses {
    param(
        [Parameter(Mandatory)][string]$StagingDir,
        [Parameter(Mandatory)][string]$InstallPrefix,
        [Parameter(Mandatory)][string]$BuildPrefix,
        [string]$SourceDir
    )

    $outDir = Join-Path $StagingDir 'licenses'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    $docRoots = @(
        (Join-Path $InstallPrefix 'share\doc\KDDockWidgets-qt6'),
        (Join-Path $InstallPrefix 'share\doc\KDDockWidgets'),
        (Join-Path $BuildPrefix 'share\doc\KDDockWidgets-qt6')
    )
    if ($SourceDir -and (Test-Path -LiteralPath $SourceDir)) {
        $docRoots += $SourceDir
    }

    $license = $null
    foreach ($root in $docRoots) {
        if (-not $license) {
            $license = Get-FirstExistingPath @(
                (Join-Path $root 'LICENSE.txt'),
                (Join-Path $root 'LICENSE'),
                (Join-Path $root 'COPYING')
            )
        }
    }
    if (-not $license) {
        throw "KDDockWidgets LICENSE.txt not found in the install or source tree."
    }
    Copy-Item -LiteralPath $license -Destination (Join-Path $outDir 'KDDockWidgets-LICENSE.txt') -Force

    $gplCombined = $null
    $gplCanonical = $null
    foreach ($root in $docRoots) {
        if (-not $gplCombined) {
            $gplCombined = Get-FirstExistingPath @(
                (Join-Path $root 'LICENSE.GPL.txt'),
                (Join-Path $root 'LICENSE.GPL')
            )
        }
        if (-not $gplCanonical) {
            $gplCanonical = Get-FirstExistingPath @(
                (Join-Path $root 'LICENSES\GPL-3.0-only.txt'),
                (Join-Path $root 'LICENSES\GPL-2.0-only.txt')
            )
        }
    }
    if ($gplCombined) {
        Copy-Item -LiteralPath $gplCombined -Destination (Join-Path $outDir 'KDDockWidgets-LICENSE.GPL.txt') -Force
    } elseif ($gplCanonical) {
        Copy-Item -LiteralPath $gplCanonical -Destination (Join-Path $outDir 'KDDockWidgets-GPL.txt') -Force
    } else {
        Write-Warning 'KDDockWidgets GPL text was not found next to LICENSE.txt.'
    }

    $licenseDir = $null
    foreach ($root in $docRoots) {
        if (-not $licenseDir) {
            $licenseDir = Get-FirstExistingPath @((Join-Path $root 'LICENSES'))
        }
    }
    if ($licenseDir) {
        Copy-Item -LiteralPath $licenseDir -Destination (Join-Path $outDir 'KDDockWidgets-LICENSES') -Recurse -Force
    }

    $thirdParty = $null
    foreach ($root in $docRoots) {
        if (-not $thirdParty) {
            $thirdParty = Get-FirstExistingPath @((Join-Path $root '3RDPARTY.md'))
        }
    }
    if ($thirdParty) {
        Copy-Item -LiteralPath $thirdParty -Destination (Join-Path $outDir 'KDDockWidgets-3RDPARTY.md') -Force
    } else {
        Write-Warning 'KDDockWidgets 3RDPARTY.md not found; its third-party notices were not copied.'
    }
}

function Assert-StagedFile {
    param(
        [Parameter(Mandatory)][string]$StagingDir,
        [Parameter(Mandatory)][string]$RelativePath,
        [Parameter(Mandatory)][string]$Description
    )
    $path = Join-Path $StagingDir $RelativePath
    if (-not (Test-Path -LiteralPath $path)) {
        throw "$Description is missing from the staged package: $path"
    }
    if ((Get-Item -LiteralPath $path).PSIsContainer -eq $false -and (Get-Item -LiteralPath $path).Length -eq 0) {
        throw "$Description is empty in the staged package: $path"
    }
}

function Invoke-StagedLaunchCheck {
    param(
        [Parameter(Mandatory)][string]$StagingDir,
        [Parameter(Mandatory)][string]$EvidenceDir
    )

    $tempRoot = Join-Path ([IO.Path]::GetTempPath()) ('ferrous-qt-verify-' + [guid]::NewGuid().ToString('N'))
    $workDir = Join-Path $tempRoot 'work'
    $profileDir = Join-Path $tempRoot 'profile'
    $tempDir = Join-Path $tempRoot 'temp'
    $verifyDir = Join-Path $tempRoot 'verify'
    $stdoutPath = Join-Path $tempRoot 'stdout.log'
    $stderrPath = Join-Path $tempRoot 'stderr.log'
    $layoutFile = Join-Path $verifyDir 'ferrous-dock-layout.json'

    New-Item -ItemType Directory -Force -Path $workDir, $profileDir, $tempDir, $verifyDir | Out-Null
    New-Item -ItemType Directory -Force -Path $EvidenceDir | Out-Null

    $exe = Join-Path $StagingDir 'ferrous_qt.exe'
    $ffi = Join-Path $StagingDir 'ferrous_ffi.dll'
    $tiktokFfi = Join-Path $StagingDir 'ferrous_tiktok_ffi.dll'
    $vst3Ffi = Join-Path $StagingDir 'ferrous_vst3_ffi.dll'
    $autotuneFfi = Join-Path $StagingDir 'ferrous_autotune_ffi.dll'
    $configFfi = Join-Path $StagingDir 'ferrous_config_ffi.dll'
    $obsImportFfi = Join-Path $StagingDir 'ferrous_obsimport_ffi.dll'
    $preflightFfi = Join-Path $StagingDir 'ferrous_preflight_ffi.dll'
    $diagnosticsFfi = Join-Path $StagingDir 'ferrous_diagnostics_ffi.dll'
    $migrateFfi = Join-Path $StagingDir 'ferrous_migrate_ffi.dll'
    $filtersFfi = Join-Path $StagingDir 'ferrous_filters_ffi.dll'
    $multiviewFfi = Join-Path $StagingDir 'ferrous_multiview_ffi.dll'
    $verticalFfi = Join-Path $StagingDir 'ferrous_vertical_ffi.dll'
    $remoteFfi = Join-Path $StagingDir 'ferrous_remote_ffi.dll'
    $remoteDispatchFfi = Join-Path $StagingDir 'ferrous_remote_dispatch_ffi.dll'
$hotkeysFfi = Join-Path $StagingDir 'ferrous_hotkeys_ffi.dll'
    $webViewLoader = Join-Path $StagingDir 'WebView2Loader.dll'
    $kddwDll = Join-Path $StagingDir 'kddockwidgets-qt62.dll'

    $envNames = @(
        'APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP',
        'KDDW_QML_IMPORT', 'FERROUS_FFI_DLL', 'FERRROUS_FFI_DLL', 'FERROUS_TIKTOK_DLL',
        'FERROUS_VST3_DLL', 'FERROUS_VST3_PATHS', 'FERROUS_AUTOTUNE_DLL',
        'FERROUS_CONFIG_DLL', 'FERROUS_CONFIG_DIR',
        'FERROUS_OBSIMPORT_DLL', 'FERROUS_PREFLIGHT_DLL', 'FERROUS_DIAGNOSTICS_DLL',
        'FERROUS_MIGRATE_DLL',
        'FERROUS_FILTERS_DLL', 'FERROUS_MULTIVIEW_DLL', 'FERROUS_VERTICAL_DLL',
        'FERROUS_HOTKEYS_DLL', 'FERROUS_REMOTE_DLL', 'FERROUS_REMOTE_DISPATCH_DLL',
        'QT_ASSUME_STDERR_HAS_CONSOLE', 'QML_IMPORT_TRACE',
        'QML_IMPORT_PATH', 'QML2_IMPORT_PATH'
    )
    $savedEnvironment = @{}
    foreach ($name in $envNames) {
        $savedEnvironment[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
    }

    $process = $null
    try {
        # A disposable profile + working directory: never touch the user's
        # %APPDATA%, %LOCALAPPDATA% or an existing dock layout.
        Set-Item -Path Env:APPDATA -Value (Join-Path $profileDir 'AppData\Roaming')
        Set-Item -Path Env:LOCALAPPDATA -Value (Join-Path $profileDir 'AppData\Local')
        Set-Item -Path Env:TEMP -Value $tempDir
        Set-Item -Path Env:TMP -Value $tempDir
        # Remove rather than set-empty: Qt's qEnvironmentVariableIsSet() treats
        # an empty value as set and would add an empty import path.
        Remove-Item Env:KDDW_QML_IMPORT -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_FFI_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERRROUS_FFI_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_TIKTOK_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_VST3_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_VST3_PATHS -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_AUTOTUNE_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_CONFIG_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_CONFIG_DIR -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_OBSIMPORT_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_PREFLIGHT_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_DIAGNOSTICS_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_MIGRATE_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_FILTERS_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_MULTIVIEW_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_VERTICAL_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_REMOTE_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_REMOTE_DISPATCH_DLL -ErrorAction SilentlyContinue
    Remove-Item Env:FERROUS_HOTKEYS_DLL -ErrorAction SilentlyContinue
        Remove-Item Env:QML_IMPORT_PATH -ErrorAction SilentlyContinue
        Remove-Item Env:QML2_IMPORT_PATH -ErrorAction SilentlyContinue
        Set-Item -Path Env:QT_ASSUME_STDERR_HAS_CONSOLE -Value '1'
        Set-Item -Path Env:QML_IMPORT_TRACE -Value '1'

        $arguments = @(
            '--verify-dir', (ConvertTo-NativeArgument $verifyDir),
            '--layout-file', (ConvertTo-NativeArgument $layoutFile),
            '--tiktok-settings', (ConvertTo-NativeArgument (Join-Path $verifyDir 'tiktok.json'))
        ) -join ' '

        $process = Start-Process -FilePath $exe -ArgumentList $arguments `
            -WorkingDirectory $workDir `
            -RedirectStandardOutput $stdoutPath `
            -RedirectStandardError $stderrPath `
            -PassThru

        $deadline = (Get-Date).AddSeconds(6)
        while (-not $process.HasExited -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 250
        }

        if ($process.HasExited) {
            $tailLines = @()
            if (Test-Path -LiteralPath $stderrPath) {
                $tailLines = @(Get-Content -LiteralPath $stderrPath -Tail 250 |
                    Where-Object { $_ -notmatch '^qt\.qml\.import:' })
                if ($tailLines.Count -eq 0) {
                    $tailLines = @(Get-Content -LiteralPath $stderrPath -Tail 15)
                }
            }
            $tail = ($tailLines | Select-Object -Last 20) -join [Environment]::NewLine
            throw ("Staged ferrous_qt.exe exited before the evidence window " +
                "(exit code $($process.ExitCode)). Stderr tail:`n$tail")
        }

        $running = Get-Process -Id $process.Id -ErrorAction Stop
        $modules = @($running.Modules)

        $kddwModule = $modules | Where-Object { $_.ModuleName -ieq 'kddockwidgets-qt62.dll' } | Select-Object -First 1
        if (-not $kddwModule) {
            throw 'kddockwidgets-qt62.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($kddwModule.FileName),
                [IO.Path]::GetFullPath($kddwDll), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("kddockwidgets-qt62.dll loaded from the wrong location: " +
                "$($kddwModule.FileName) (expected $kddwDll)")
        }

        $ffiModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_ffi.dll' } | Select-Object -First 1
        if (-not $ffiModule) {
            throw 'ferrous_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($ffiModule.FileName),
                [IO.Path]::GetFullPath($ffi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_ffi.dll loaded from the wrong location: " +
                "$($ffiModule.FileName) (expected $ffi)")
        }

        $tiktokModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_tiktok_ffi.dll' } | Select-Object -First 1
        if (-not $tiktokModule) {
            throw 'ferrous_tiktok_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($tiktokModule.FileName),
                [IO.Path]::GetFullPath($tiktokFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_tiktok_ffi.dll loaded from the wrong location: " +
                "$($tiktokModule.FileName) (expected $tiktokFfi)")
        }

        $vst3Module = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_vst3_ffi.dll' } | Select-Object -First 1
        if (-not $vst3Module) {
            throw 'ferrous_vst3_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($vst3Module.FileName),
                [IO.Path]::GetFullPath($vst3Ffi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_vst3_ffi.dll loaded from the wrong location: " +
                "$($vst3Module.FileName) (expected $vst3Ffi)")
        }

        $autotuneModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_autotune_ffi.dll' } | Select-Object -First 1
        if (-not $autotuneModule) {
            throw 'ferrous_autotune_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($autotuneModule.FileName),
                [IO.Path]::GetFullPath($autotuneFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_autotune_ffi.dll loaded from the wrong location: " +
                "$($autotuneModule.FileName) (expected $autotuneFfi)")
        }

        $configModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_config_ffi.dll' } | Select-Object -First 1
        if (-not $configModule) {
            throw 'ferrous_config_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($configModule.FileName),
                [IO.Path]::GetFullPath($configFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_config_ffi.dll loaded from the wrong location: " +
                "$($configModule.FileName) (expected $configFfi)")
        }

        $obsImportModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_obsimport_ffi.dll' } | Select-Object -First 1
        if (-not $obsImportModule) {
            throw 'ferrous_obsimport_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($obsImportModule.FileName),
                [IO.Path]::GetFullPath($obsImportFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_obsimport_ffi.dll loaded from the wrong location: " +
                "$($obsImportModule.FileName) (expected $obsImportFfi)")
        }

        $preflightModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_preflight_ffi.dll' } | Select-Object -First 1
        if (-not $preflightModule) {
            throw 'ferrous_preflight_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($preflightModule.FileName),
                [IO.Path]::GetFullPath($preflightFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_preflight_ffi.dll loaded from the wrong location: " +
                "$($preflightModule.FileName) (expected $preflightFfi)")
        }

        $diagnosticsModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_diagnostics_ffi.dll' } | Select-Object -First 1
        if (-not $diagnosticsModule) {
            throw 'ferrous_diagnostics_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($diagnosticsModule.FileName),
                [IO.Path]::GetFullPath($diagnosticsFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_diagnostics_ffi.dll loaded from the wrong location: " +
                "$($diagnosticsModule.FileName) (expected $diagnosticsFfi)")
        }

        $migrateModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_migrate_ffi.dll' } | Select-Object -First 1
        if (-not $migrateModule) {
            throw 'ferrous_migrate_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($migrateModule.FileName),
                [IO.Path]::GetFullPath($migrateFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_migrate_ffi.dll loaded from the wrong location: " +
                "$($migrateModule.FileName) (expected $migrateFfi)")
        }

        $filtersModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_filters_ffi.dll' } | Select-Object -First 1
        if (-not $filtersModule) {
            throw 'ferrous_filters_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($filtersModule.FileName),
                [IO.Path]::GetFullPath($filtersFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_filters_ffi.dll loaded from the wrong location: " +
                "$($filtersModule.FileName) (expected $filtersFfi)")
        }

        $multiviewModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_multiview_ffi.dll' } | Select-Object -First 1
        if (-not $multiviewModule) {
            throw 'ferrous_multiview_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($multiviewModule.FileName),
                [IO.Path]::GetFullPath($multiviewFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_multiview_ffi.dll loaded from the wrong location: " +
                "$($multiviewModule.FileName) (expected $multiviewFfi)")
        }

        $hotkeysModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_hotkeys_ffi.dll' } | Select-Object -First 1
        if (-not $hotkeysModule) {
            throw 'ferrous_hotkeys_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($hotkeysModule.FileName),
                [IO.Path]::GetFullPath($hotkeysFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_hotkeys_ffi.dll loaded from the wrong location: " +
                "$($hotkeysModule.FileName) (expected $hotkeysFfi)")
        }

        $verticalModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_vertical_ffi.dll' } | Select-Object -First 1
        if (-not $verticalModule) {
            throw 'ferrous_vertical_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($verticalModule.FileName),
                [IO.Path]::GetFullPath($verticalFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_vertical_ffi.dll loaded from the wrong location: " +
                "$($verticalModule.FileName) (expected $verticalFfi)")
        }

        $remoteModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_remote_ffi.dll' } | Select-Object -First 1
        if (-not $remoteModule) {
            throw 'ferrous_remote_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($remoteModule.FileName),
                [IO.Path]::GetFullPath($remoteFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_remote_ffi.dll loaded from the wrong location: " +
                "$($remoteModule.FileName) (expected $remoteFfi)")
        }

        $remoteDispatchModule = $modules | Where-Object { $_.ModuleName -ieq 'ferrous_remote_dispatch_ffi.dll' } | Select-Object -First 1
        if (-not $remoteDispatchModule) {
            throw 'ferrous_remote_dispatch_ffi.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($remoteDispatchModule.FileName),
                [IO.Path]::GetFullPath($remoteDispatchFfi), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("ferrous_remote_dispatch_ffi.dll loaded from the wrong location: " +
                "$($remoteDispatchModule.FileName) (expected $remoteDispatchFfi)")
        }

        $webViewModule = $modules | Where-Object { $_.ModuleName -ieq 'WebView2Loader.dll' } | Select-Object -First 1
        if (-not $webViewModule) {
            throw 'WebView2Loader.dll was not loaded by the staged process.'
        }
        if (-not [string]::Equals([IO.Path]::GetFullPath($webViewModule.FileName),
                [IO.Path]::GetFullPath($webViewLoader), [StringComparison]::OrdinalIgnoreCase)) {
            throw ("WebView2Loader.dll loaded from the wrong location: " +
                "$($webViewModule.FileName) (expected $webViewLoader)")
        }

        if (-not (Test-Path -LiteralPath $stderrPath)) {
            throw "Qt stderr log was not created: $stderrPath"
        }
        # The process-alive window above is enough to catch a crash, but a cold first launch
        # (Defender scanning ~370 MB just written by windeployqt) can take far longer than six
        # seconds to print the KDDW import line. Wait for the line instead of sampling once.
        $logDeadline = (Get-Date).AddSeconds(60)
        do {
            $log = Get-Content -LiteralPath $stderrPath -Raw -ErrorAction SilentlyContinue
            if ($log -match 'KDDW import paths:' -or $process.HasExited) {
                break
            }
            Start-Sleep -Milliseconds 250
        } while ((Get-Date) -lt $logDeadline)
        if ($null -eq $log) { $log = '' }
        $stagingSlash = $StagingDir -replace '\\', '/'

        if ($log -notmatch 'KDDW import paths:') {
            throw 'Qt log does not contain the KDDW import-path line.'
        }
        if ($log -notmatch [regex]::Escape($stagingSlash)) {
            throw "Qt log does not reference the staged package directory: $stagingSlash"
        }
        if ($log -notmatch 'com\.kdab\.dockwidgets') {
            throw 'Qt log does not show the com.kdab.dockwidgets QML import being resolved.'
        }
        if ($log -match 'module "com\.kdab\.dockwidgets" is not installed') {
            throw 'Qt reported that the KDDockWidgets QML module is not installed.'
        }
        if ($log -match 'failed to load FerrousShell/Main') {
            throw 'Qt failed to load the FerrousShell QML module.'
        }
        if ($log -notmatch [regex]::Escape($ffi)) {
            throw "Qt log does not reference the staged ferrous_ffi.dll: $ffi"
        }
        if ($log -notmatch [regex]::Escape($tiktokFfi)) {
            throw "Qt log does not reference the staged ferrous_tiktok_ffi.dll: $tiktokFfi"
        }
        if ($log -notmatch [regex]::Escape($vst3Ffi)) {
            throw "Qt log does not reference the staged ferrous_vst3_ffi.dll: $vst3Ffi"
        }
        if ($log -notmatch [regex]::Escape($autotuneFfi)) {
            throw "Qt log does not reference the staged ferrous_autotune_ffi.dll: $autotuneFfi"
        }
        if ($log -notmatch [regex]::Escape($configFfi)) {
            throw "Qt log does not reference the staged ferrous_config_ffi.dll: $configFfi"
        }
        if ($log -notmatch [regex]::Escape($obsImportFfi)) {
            throw "Qt log does not reference the staged ferrous_obsimport_ffi.dll: $obsImportFfi"
        }
        if ($log -notmatch [regex]::Escape($preflightFfi)) {
            throw "Qt log does not reference the staged ferrous_preflight_ffi.dll: $preflightFfi"
        }
        if ($log -notmatch [regex]::Escape($diagnosticsFfi)) {
            throw "Qt log does not reference the staged ferrous_diagnostics_ffi.dll: $diagnosticsFfi"
        }
        if ($log -notmatch [regex]::Escape($migrateFfi)) {
            throw "Qt log does not reference the staged ferrous_migrate_ffi.dll: $migrateFfi"
        }
        if ($log -notmatch [regex]::Escape($filtersFfi)) {
            throw "Qt log does not reference the staged ferrous_filters_ffi.dll: $filtersFfi"
        }
        if ($log -notmatch [regex]::Escape($multiviewFfi)) {
            throw "Qt log does not reference the staged ferrous_multiview_ffi.dll: $multiviewFfi"
        }
        if ($log -notmatch [regex]::Escape($hotkeysFfi)) {
            throw "Qt log does not reference the staged ferrous_hotkeys_ffi.dll: $hotkeysFfi"
        }
        if ($log -notmatch [regex]::Escape($verticalFfi)) {
            throw "Qt log does not reference the staged ferrous_vertical_ffi.dll: $verticalFfi"
        }
        if ($log -notmatch [regex]::Escape($remoteFfi)) {
            throw "Qt log does not reference the staged ferrous_remote_ffi.dll: $remoteFfi"
        }
        if ($log -notmatch [regex]::Escape($remoteDispatchFfi)) {
            throw ("Qt log does not reference the staged ferrous_remote_dispatch_ffi.dll: " +
                $remoteDispatchFfi)
        }

        # This dev build's executable still contains the compile-time
        # KDDW_QML_IMPORT_DIR fallback. Record which qmldir actually won so the
        # evidence is honest; the staged module itself is checked above.
        $kddwQmlFrom = 'unknown'
        $kddwQmlLine = $log -split "`n" |
            Where-Object { $_ -match 'importExtension:.*com[\\/]kdab[\\/]dockwidgets[\\/]qmldir' } |
            Select-Object -First 1
        if ($kddwQmlLine) {
            $kddwQmlFrom = if ($kddwQmlLine -match [regex]::Escape($stagingSlash)) {
                'staging'
            } else {
                'compile-time fallback'
            }
        }

        $summary = @(
            "pid=$($process.Id)",
            "kddockwidgets-qt62.dll=$($kddwModule.FileName)",
            "ferrous_ffi.dll=$($ffiModule.FileName)",
            "ferrous_tiktok_ffi.dll=$($tiktokModule.FileName)",
            "ferrous_vst3_ffi.dll=$($vst3Module.FileName)",
            "ferrous_autotune_ffi.dll=$($autotuneModule.FileName)",
            "ferrous_config_ffi.dll=$($configModule.FileName)",
            "ferrous_obsimport_ffi.dll=$($obsImportModule.FileName)",
            "ferrous_preflight_ffi.dll=$($preflightModule.FileName)",
            "ferrous_diagnostics_ffi.dll=$($diagnosticsModule.FileName)",
            "ferrous_migrate_ffi.dll=$($migrateModule.FileName)",
            "ferrous_filters_ffi.dll=$($filtersModule.FileName)",
            "ferrous_multiview_ffi.dll=$($multiviewModule.FileName)",
            "ferrous_hotkeys_ffi.dll=$($hotkeysModule.FileName)",
            "ferrous_vertical_ffi.dll=$($verticalModule.FileName)",
            "ferrous_remote_ffi.dll=$($remoteModule.FileName)",
            "ferrous_remote_dispatch_ffi.dll=$($remoteDispatchModule.FileName)",
            "WebView2Loader.dll=$($webViewModule.FileName)",
            "kddw_qml_qmldir=$kddwQmlFrom",
            "staging=$StagingDir",
            "workdir=$workDir",
            'result=alive after 6 s; KDDW QML import + staged DLLs observed'
        )
        Set-Content -LiteralPath (Join-Path $EvidenceDir 'launch-summary.txt') -Value $summary
        Copy-Item -LiteralPath $stderrPath -Destination (Join-Path $EvidenceDir 'launch-stderr.log') -Force
        if (Test-Path -LiteralPath $stdoutPath) {
            Copy-Item -LiteralPath $stdoutPath -Destination (Join-Path $EvidenceDir 'launch-stdout.log') -Force
        }

        return [pscustomobject]@{
            Pid = $process.Id
            KddwModule = $kddwModule.FileName
            FfiModule = $ffiModule.FileName
            KddwQmlFrom = $kddwQmlFrom
            LogPath = (Join-Path $EvidenceDir 'launch-stderr.log')
        }
    } finally {
        if ($process -and -not $process.HasExited) {
            # Kill only the PID we launched; never a broad Get-Process pattern.
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
            Wait-Process -Id $process.Id -Timeout 10 -ErrorAction SilentlyContinue
        }
        foreach ($name in $envNames) {
            $value = $savedEnvironment[$name]
            if ($null -eq $value) {
                Remove-Item "Env:$name" -ErrorAction SilentlyContinue
            } else {
                Set-Item -Path "Env:$name" -Value $value
            }
        }
        # Process exit can take a moment to release the redirected log handles.
        for ($attempt = 0; $attempt -lt 6 -and (Test-Path -LiteralPath $tempRoot); $attempt++) {
            if ($attempt -gt 0) {
                Start-Sleep -Milliseconds 250
            }
            Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $tempRoot) {
            Write-Warning "Could not remove temporary verification directory: $tempRoot"
        }
    }
}

# ---------------------------------------------------------------------------
# Resolve parameters and guard the shipping trees
# ---------------------------------------------------------------------------

$BuildDir = Resolve-FullPath $BuildDir
$OutputDir = Resolve-FullPath $OutputDir
$QtPrefix = Resolve-FullPath $QtPrefix
$KddwInstallPrefix = Resolve-FullPath $KddwInstallPrefix
$KddwBuildPrefix = Resolve-FullPath $KddwBuildPrefix
$QtLicenseDir = if ($QtLicenseDir) { Resolve-FullPath $QtLicenseDir } else { $null }
$KddwSourceDir = if ($KddwSourceDir -and (Test-Path -LiteralPath $KddwSourceDir)) {
    Resolve-FullPath $KddwSourceDir
} else {
    $null
}

foreach ($shipping in @('dist', 'dist-redist', 'release')) {
    $shippingPath = Resolve-FullPath (Join-Path $RepoRoot $shipping)
    if ($OutputDir -eq $shippingPath -or
        $OutputDir.StartsWith($shippingPath + [IO.Path]::DirectorySeparatorChar,
            [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to write the Qt package into the shipping '$shipping' tree: $OutputDir"
    }
}
if ($OutputDir -eq $RepoRoot) {
    throw "Refusing to use the repository root as OutputDir."
}

$windeployqt = Join-Path $QtPrefix 'bin\windeployqt.exe'
Assert-PathExists $windeployqt 'windeployqt.exe (check -QtPrefix)'
Assert-PathExists (Join-Path $KddwInstallPrefix 'lib\cmake\KDDockWidgets-qt6\KDDockWidgets-qt6Config.cmake') `
    'KDDockWidgets CMake package (check -KddwInstallPrefix)'

$qmlModule = Find-KddwQmlModule -BuildPrefix $KddwBuildPrefix -InstallPrefix $KddwInstallPrefix
$kddwRuntime = Find-KddwRuntimeDll -BuildPrefix $KddwBuildPrefix `
    -InstallPrefix $KddwInstallPrefix -UiQtBuildDir $BuildDir

$ffiDll = Join-Path $RepoRoot 'target\release\ferrous_ffi.dll'
Assert-PathExists $ffiDll 'ferrous_ffi.dll (run cargo build --release -p ferrous-ffi)'
$tiktokFfiDll = Join-Path $RepoRoot 'target\release\ferrous_tiktok_ffi.dll'
Assert-PathExists $tiktokFfiDll 'ferrous_tiktok_ffi.dll (run cargo build --release -p ferrous-tiktok-ffi)'
$vst3FfiDll = Join-Path $RepoRoot 'target\release\ferrous_vst3_ffi.dll'
Assert-PathExists $vst3FfiDll 'ferrous_vst3_ffi.dll (run cargo build --release -p ferrous-vst3-ffi)'
$autotuneFfiDll = Join-Path $RepoRoot 'target\release\ferrous_autotune_ffi.dll'
Assert-PathExists $autotuneFfiDll 'ferrous_autotune_ffi.dll (run cargo build --release -p ferrous-autotune-ffi)'
$configFfiDll = Join-Path $RepoRoot 'target\release\ferrous_config_ffi.dll'
Assert-PathExists $configFfiDll 'ferrous_config_ffi.dll (run cargo build --release -p ferrous-config-ffi)'
$obsImportFfiDll = Join-Path $RepoRoot 'target\release\ferrous_obsimport_ffi.dll'
Assert-PathExists $obsImportFfiDll 'ferrous_obsimport_ffi.dll (run cargo build --release -p ferrous-obsimport-ffi)'
$preflightFfiDll = Join-Path $RepoRoot 'target\release\ferrous_preflight_ffi.dll'
Assert-PathExists $preflightFfiDll 'ferrous_preflight_ffi.dll (run cargo build --release -p ferrous-preflight-ffi)'
$diagnosticsFfiDll = Join-Path $RepoRoot 'target\release\ferrous_diagnostics_ffi.dll'
Assert-PathExists $diagnosticsFfiDll 'ferrous_diagnostics_ffi.dll (run cargo build --release -p ferrous-diagnostics-ffi)'
$migrateFfiDll = Join-Path $RepoRoot 'target\release\ferrous_migrate_ffi.dll'
Assert-PathExists $migrateFfiDll 'ferrous_migrate_ffi.dll (run cargo build --release -p ferrous-migrate-ffi)'
$filtersFfiDll = Join-Path $RepoRoot 'target\release\ferrous_filters_ffi.dll'
Assert-PathExists $filtersFfiDll 'ferrous_filters_ffi.dll (run cargo build --release -p ferrous-filters-ffi)'
$multiviewFfiDll = Join-Path $RepoRoot 'target\release\ferrous_multiview_ffi.dll'
$verticalFfiDll = Join-Path $RepoRoot 'target\release\ferrous_vertical_ffi.dll'
$hotkeysFfiDll = Join-Path $RepoRoot 'target\release\ferrous_hotkeys_ffi.dll'
$remoteFfiDll = Join-Path $RepoRoot 'target\release\ferrous_remote_ffi.dll'
$remoteDispatchFfiDll = Join-Path $RepoRoot 'target\release\ferrous_remote_dispatch_ffi.dll'
Assert-PathExists $multiviewFfiDll 'ferrous_multiview_ffi.dll (run cargo build --release -p ferrous-multiview-ffi)'
Assert-PathExists $verticalFfiDll 'ferrous_vertical_ffi.dll (run cargo build --release -p ferrous-vertical-ffi)'
Assert-PathExists $hotkeysFfiDll 'ferrous_hotkeys_ffi.dll (run cargo build --release -p ferrous-hotkeys-ffi)'
Assert-PathExists $remoteFfiDll 'ferrous_remote_ffi.dll (run cargo build --release -p ferrous-remote-ffi)'
Assert-PathExists $remoteDispatchFfiDll 'ferrous_remote_dispatch_ffi.dll (run cargo build --release -p ferrous-remote-dispatch-ffi)'
# Virtual camera source: the cdylib of ferrous-vcam-source (NOT the ferrous-vcam
# rlib, which has no DLL). CI renames target\release\ferrous_vcam_source.dll to
# ferrous_vcam.dll because the shell and the Frame Server load it by that name:
# the egui app looks for ferrous_vcam.dll beside its exe (app/src/app.rs:1275).
# OBS plugin host: ferrous_obs::host_path() is FERROUS_OBS_HOST or
# <exe>\ferrous-obs-host.exe (crates/ferrous-obs/src/lib.rs:31-44), so it ships
# beside the shell in the package root, not in a subfolder.
# Both are small helper builds that neither windeployqt nor the FFI crate lists
# cover, so build them on demand instead of failing an otherwise complete
# payload. -SkipBuild still means "do not run CMake".
$vcamDll = Join-Path $RepoRoot 'target\release\ferrous_vcam_source.dll'
$obsHostExe = Join-Path $RepoRoot 'target\release\ferrous-obs-host.exe'
$helperCrates = @()
if (-not (Test-Path -LiteralPath $vcamDll)) { $helperCrates += @('-p', 'ferrous-vcam-source') }
if (-not (Test-Path -LiteralPath $obsHostExe)) { $helperCrates += @('-p', 'ferrous-obs-host') }
if ($helperCrates.Count -gt 0) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw ('cargo is not on PATH, and the payload helpers are not built: run cargo build ' +
            '--release -p ferrous-vcam-source -p ferrous-obs-host before packaging.')
    }
    Write-Step "Building payload helpers ($($helperCrates -join ' '))"
    & cargo build --release --locked @helperCrates
    if ($LASTEXITCODE -ne 0) {
        throw "Building the virtual camera source / OBS plugin host failed (exit code $LASTEXITCODE)."
    }
}
Assert-PathExists $vcamDll 'ferrous_vcam_source.dll (run cargo build --release -p ferrous-vcam-source)'
Assert-PathExists $obsHostExe 'ferrous-obs-host.exe (run cargo build --release -p ferrous-obs-host)'
# WebView2Loader is a load-time import of ferrous_qt.exe. CMake copies it into
# the build directory; windeployqt does not know about it, so stage it here.
$webView2Loader = Join-Path $BuildDir 'WebView2Loader.dll'
Assert-PathExists $webView2Loader 'WebView2Loader.dll in the ui-qt build directory'
# The Browser dock serves this page from <exe>\web via the ferrous.local virtual
# host. Without it WebViewHost falls back to https://example.com/.
$browserHome = Join-Path $UiQtDir 'web\browser-home.html'
Assert-PathExists $browserHome 'web/browser-home.html (the Browser dock home page)'
# ui-qt/CMakeLists.txt stages the workspace test effect as a real .vst3 bundle
# under <exe>\vst3-plugins. Vst3Bridge adds that folder to its scan paths, so the
# packaged dock finds it offline.
$vst3TestBundle = Join-Path $BuildDir 'vst3-plugins\FerrousTestGain.vst3\Contents\x86_64-win\FerrousTestGain.vst3'
Assert-PathExists $vst3TestBundle ('vst3-plugins test bundle in the ui-qt build directory ' +
    '(cargo build -p vst3-test-gain, then cmake --build)')
$notices = Join-Path $RepoRoot 'THIRD-PARTY-NOTICES.md'
Assert-PathExists $notices 'THIRD-PARTY-NOTICES.md'

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------

$vcvars = Find-VcVars -ExplicitPath $VcVars
if (-not $SkipBuild) {
    if (-not $vcvars) {
        throw ('Could not find vcvars64.bat. Pass -VcVars "C:\...\vcvars64.bat".')
    }
    Write-Step "Importing MSVC environment from $vcvars"
    Import-VcVarsEnvironment -VcVarsPath $vcvars

    foreach ($tool in @('cmake', 'ninja')) {
        if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
            throw "$tool is not on PATH after vcvars64.bat."
        }
    }

    Write-Step "Configuring ui-qt ($Configuration)"
    $prefixPath = "$QtPrefix;$KddwInstallPrefix"
    $qmlImportDir = $KddwBuildPrefix -replace '\\', '/'
    Invoke-NativeStep -FilePath 'cmake' -Description 'CMake configure' -Arguments @(
        '-S', $UiQtDir,
        '-B', $BuildDir,
        '-G', 'Ninja',
        "-DCMAKE_BUILD_TYPE=$Configuration",
        "-DCMAKE_PREFIX_PATH=$prefixPath",
        "-DKDDW_QML_IMPORT_DIR=$qmlImportDir"
    )

    Write-Step "Building ui-qt"
    Invoke-NativeStep -FilePath 'cmake' -Description 'CMake build' -Arguments @(
        '--build', $BuildDir
    )
} elseif ($vcvars) {
    # windeployqt looks at VCINSTALLDIR to decide whether to deploy the MSVC
    # runtime. Import the same environment for -SkipBuild if it is available.
    Import-VcVarsEnvironment -VcVarsPath $vcvars
} else {
    Write-Warning 'vcvars64.bat not found; windeployqt may skip the MSVC runtime.'
}

$exe = Join-Path $BuildDir 'ferrous_qt.exe'
Assert-PathExists $exe 'ferrous_qt.exe in the build directory (build ui-qt or omit -SkipBuild)'

# ---------------------------------------------------------------------------
# Stage
# ---------------------------------------------------------------------------

$Staging = Join-Path $OutputDir 'FerrousStudio-Qt'
if (Test-Path -LiteralPath $Staging) {
    Write-Step "Removing previous staging folder $Staging"
    Remove-Item -LiteralPath $Staging -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $Staging | Out-Null
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null

Write-Step "Staging executable, FFI, KDDockWidgets runtime and QML module"
Copy-Item -LiteralPath $exe -Destination (Join-Path $Staging 'ferrous_qt.exe') -Force
Copy-Item -LiteralPath $ffiDll -Destination (Join-Path $Staging 'ferrous_ffi.dll') -Force
Copy-Item -LiteralPath $tiktokFfiDll -Destination (Join-Path $Staging 'ferrous_tiktok_ffi.dll') -Force
Copy-Item -LiteralPath $vst3FfiDll -Destination (Join-Path $Staging 'ferrous_vst3_ffi.dll') -Force
Copy-Item -LiteralPath $autotuneFfiDll -Destination (Join-Path $Staging 'ferrous_autotune_ffi.dll') -Force
Copy-Item -LiteralPath $configFfiDll -Destination (Join-Path $Staging 'ferrous_config_ffi.dll') -Force
Copy-Item -LiteralPath $obsImportFfiDll -Destination (Join-Path $Staging 'ferrous_obsimport_ffi.dll') -Force
Copy-Item -LiteralPath $preflightFfiDll -Destination (Join-Path $Staging 'ferrous_preflight_ffi.dll') -Force
Copy-Item -LiteralPath $diagnosticsFfiDll -Destination (Join-Path $Staging 'ferrous_diagnostics_ffi.dll') -Force
# Staged for the first-run migration wizard. The bridge loads it at startup
# (discovery is deferred to the dialog), so the packaged-process assertion sees
# it and the Qt log names the staged path.
Copy-Item -LiteralPath $migrateFfiDll -Destination (Join-Path $Staging 'ferrous_migrate_ffi.dll') -Force
# Staged for the Filters panel. The bridge loads it at startup (the panel may be
# closed, but the packaged-process assertion needs the module), so it is also
# listed in the Loaded-from-staging check below.
Copy-Item -LiteralPath $filtersFfiDll -Destination (Join-Path $Staging 'ferrous_filters_ffi.dll') -Force
# Staged for the Multiview panel. The bridge loads it at startup, so the
# packaged-process assertion sees it even though the dock is closed by default.
Copy-Item -LiteralPath $multiviewFfiDll -Destination (Join-Path $Staging 'ferrous_multiview_ffi.dll') -Force
# Staged for the Vertical canvas editor. The bridge loads it at startup, so the
# packaged-process assertion sees it even though the dock is closed by default.
Copy-Item -LiteralPath $verticalFfiDll -Destination (Join-Path $Staging 'ferrous_vertical_ffi.dll') -Force
# Staged for global hotkeys; the bridge loads it at startup and registers defaults.
Copy-Item -LiteralPath $hotkeysFfiDll -Destination (Join-Path $Staging 'ferrous_hotkeys_ffi.dll') -Force
# Remote control: both libraries load at startup (the server stays stopped until
# the settings say otherwise), so the packaged-process assertion sees them.
Copy-Item -LiteralPath $remoteFfiDll -Destination (Join-Path $Staging 'ferrous_remote_ffi.dll') -Force
Copy-Item -LiteralPath $remoteDispatchFfiDll -Destination (Join-Path $Staging 'ferrous_remote_dispatch_ffi.dll') -Force
# Virtual camera: shipped as ferrous_vcam.dll beside the shell (the name the
# app/engine and the Frame Server COM registration expect). The DLL is inert
# until it is registered machine-wide: installer/FerrousQt.iss runs
# `regsvr32 /s "<app>\ferrous_vcam.dll"` after the files are copied, exactly
# like the egui app's Tools -> Install Virtual Camera. See docs/QT-PACKAGING.md.
Copy-Item -LiteralPath $vcamDll -Destination (Join-Path $Staging 'ferrous_vcam.dll') -Force
# OBS plugin host: ferrous_obs::host_path() resolves <exe>\ferrous-obs-host.exe,
# so it must sit in the package root beside ferrous_qt.exe. It still needs a
# local OBS Studio 30-32 install for its libobs.
Copy-Item -LiteralPath $obsHostExe -Destination (Join-Path $Staging 'ferrous-obs-host.exe') -Force
Copy-Item -LiteralPath $webView2Loader -Destination (Join-Path $Staging 'WebView2Loader.dll') -Force
Copy-Item -LiteralPath $kddwRuntime -Destination (Join-Path $Staging 'kddockwidgets-qt62.dll') -Force

# Browser dock payload: WebViewHost maps <exe>\web to https://ferrous.local and
# loads browser-home.html from there. windeployqt does not know about it.
$webStage = Join-Path $Staging 'web'
New-Item -ItemType Directory -Force -Path $webStage | Out-Null
Copy-Item -LiteralPath $browserHome -Destination (Join-Path $webStage 'browser-home.html') -Force

# VST3 test bundle: the same folder layout ui-qt/CMakeLists.txt stages, so
# Vst3Bridge's <exe>\vst3-plugins scan path resolves it in the package.
$vst3Stage = Join-Path $Staging 'vst3-plugins'
New-Item -ItemType Directory -Force -Path $vst3Stage | Out-Null
Copy-Item -Path (Join-Path $BuildDir 'vst3-plugins\*') -Destination $vst3Stage -Recurse -Force

$moduleParent = Join-Path $Staging 'com\kdab'
New-Item -ItemType Directory -Force -Path $moduleParent | Out-Null
Copy-Item -LiteralPath $qmlModule -Destination $moduleParent -Recurse -Force
$stagedModule = Join-Path $moduleParent 'dockwidgets'

# FFmpeg beside the shell: ferrous_encode::ffmpeg::locate searches Settings, then
# <exe>\ffmpeg.exe, then <exe>\ffmpeg\bin\ffmpeg.exe, then PATH. Shipping it is the
# only way a clean machine records on first launch (docs/FFMPEG-STRATEGY.md, option A).
# ffprobe is test-only and is not staged.
$ffmpegExe = Resolve-Ffmpeg $FfmpegPath
Copy-Item -LiteralPath $ffmpegExe -Destination (Join-Path $Staging 'ffmpeg.exe') -Force
$ffmpegLicense = if ($env:FFMPEG_LICENSE -and (Test-Path -LiteralPath $env:FFMPEG_LICENSE)) {
    $env:FFMPEG_LICENSE
} else {
    $local = Join-Path $RepoRoot 'dist\ffmpeg\LICENSE.txt'
    if (Test-Path -LiteralPath $local) { $local } else { $null }
}
if ($ffmpegLicense) {
    $licenseStage = Join-Path $Staging 'licenses'
    New-Item -ItemType Directory -Force -Path $licenseStage | Out-Null
    Copy-Item -LiteralPath $ffmpegLicense -Destination (Join-Path $licenseStage 'ffmpeg-LICENSE.txt') -Force
} else {
    Write-Warning ("The FFmpeg licence text was not found (set FFMPEG_LICENSE or put it at " +
        "dist\ffmpeg\LICENSE.txt). The payload still records, but the GPL text must ship; " +
        "see docs/FFMPEG_SOURCE.md.")
}

# A quarantined or truncated binary reads as "not found" at record time, so prove
# the staged copy runs before the package is built around it.
$ffmpegCheck = & (Join-Path $Staging 'ffmpeg.exe') -version 2>&1 | Select-Object -First 1
if ($LASTEXITCODE -ne 0 -or -not $ffmpegCheck) {
    throw "The staged ffmpeg.exe did not run (exit $LASTEXITCODE): $ffmpegCheck"
}

# The build tree carries link libraries/exports that must not ship.
foreach ($pattern in @('*.exp', '*.lib', '*.pdb', '*.ilk')) {
    Remove-Item -Path (Join-Path $stagedModule $pattern) -Force -ErrorAction SilentlyContinue
}

Assert-StagedFile $Staging 'ferrous_qt.exe' 'ferrous_qt.exe'
Assert-StagedFile $Staging 'ffmpeg.exe' 'ffmpeg.exe (bundled encoder)'
Assert-StagedFile $Staging 'ferrous_ffi.dll' 'ferrous_ffi.dll'
Assert-StagedFile $Staging 'ferrous_tiktok_ffi.dll' 'ferrous_tiktok_ffi.dll'
Assert-StagedFile $Staging 'ferrous_vst3_ffi.dll' 'ferrous_vst3_ffi.dll'
Assert-StagedFile $Staging 'ferrous_autotune_ffi.dll' 'ferrous_autotune_ffi.dll'
Assert-StagedFile $Staging 'ferrous_config_ffi.dll' 'ferrous_config_ffi.dll'
Assert-StagedFile $Staging 'ferrous_obsimport_ffi.dll' 'ferrous_obsimport_ffi.dll'
Assert-StagedFile $Staging 'ferrous_preflight_ffi.dll' 'ferrous_preflight_ffi.dll'
Assert-StagedFile $Staging 'ferrous_diagnostics_ffi.dll' 'ferrous_diagnostics_ffi.dll'
Assert-StagedFile $Staging 'ferrous_migrate_ffi.dll' 'ferrous_migrate_ffi.dll'
Assert-StagedFile $Staging 'ferrous_filters_ffi.dll' 'ferrous_filters_ffi.dll'
Assert-StagedFile $Staging 'ferrous_multiview_ffi.dll' 'ferrous_multiview_ffi.dll'
Assert-StagedFile $Staging 'ferrous_vertical_ffi.dll' 'ferrous_vertical_ffi.dll'
Assert-StagedFile $Staging 'ferrous_hotkeys_ffi.dll' 'ferrous_hotkeys_ffi.dll'
Assert-StagedFile $Staging 'ferrous_remote_ffi.dll' 'ferrous_remote_ffi.dll'
Assert-StagedFile $Staging 'ferrous_remote_dispatch_ffi.dll' 'ferrous_remote_dispatch_ffi.dll'
# Neither is loaded by the shell at launch, so the launch check below cannot see
# them: the virtual camera DLL is only loaded by the Frame Server once the
# camera is registered and started, and the OBS host is spawned per plugin
# source. Assert them here so they cannot silently drop out of the payload.
Assert-StagedFile $Staging 'ferrous_vcam.dll' 'ferrous_vcam.dll (virtual camera source)'
Assert-StagedFile $Staging 'ferrous-obs-host.exe' 'ferrous-obs-host.exe (OBS plugin host)'
Assert-StagedFile $Staging 'WebView2Loader.dll' 'WebView2Loader.dll'
Assert-StagedFile $Staging 'kddockwidgets-qt62.dll' 'kddockwidgets-qt62.dll'
Assert-StagedFile $Staging 'web\browser-home.html' 'Browser home page (web/browser-home.html)'
Assert-StagedFile $Staging 'vst3-plugins\FerrousTestGain.vst3\Contents\x86_64-win\FerrousTestGain.vst3' 'VST3 test bundle (vst3-plugins)'
Assert-StagedFile $Staging 'com\kdab\dockwidgets\qmldir' 'KDDW QML qmldir'
Assert-StagedFile $Staging 'com\kdab\dockwidgets\kddockwidgetsplugin.dll' 'KDDW QML plugin'
Assert-StagedFile $Staging 'com\kdab\dockwidgets\kddockwidgets.qmltypes' 'KDDW QML type info'

Write-Step 'Running windeployqt'
$windeployLog = Join-Path $OutputDir 'windeployqt.log'
$deployArg = if ($Configuration -eq 'Debug') { '--debug' } else { '--release' }
$previousErrorAction = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
try {
    & $windeployqt $deployArg --qmldir $UiQtDir (Join-Path $Staging 'ferrous_qt.exe') 2>&1 |
        Tee-Object -FilePath $windeployLog
    $windeployExit = $LASTEXITCODE
} finally {
    $ErrorActionPreference = $previousErrorAction
}
if ($windeployExit -ne 0) {
    throw "windeployqt failed with exit code $windeployExit. See $windeployLog"
}

Write-Step 'Copying licences and notices'
Copy-QtLicenses -StagingDir $Staging -QtRoot $QtPrefix -LicenseDir $QtLicenseDir `
    -KddwInstallRoot $KddwInstallPrefix
Copy-KddwLicenses -StagingDir $Staging -InstallPrefix $KddwInstallPrefix `
    -BuildPrefix $KddwBuildPrefix -SourceDir $KddwSourceDir
Copy-Item -LiteralPath $notices -Destination (Join-Path $Staging 'THIRD-PARTY-NOTICES.md') -Force
$repoLicense = Join-Path $RepoRoot 'LICENSE'
if (Test-Path -LiteralPath $repoLicense) {
    Copy-Item -LiteralPath $repoLicense -Destination (Join-Path $Staging 'LICENSE') -Force
}

# ---------------------------------------------------------------------------
# Post-deploy checks
# ---------------------------------------------------------------------------

Write-Step 'Checking the staged tree'
foreach ($required in @(
    @('platforms\qwindows.dll', 'Qt platform plugin'),
    @('Qt6Core.dll', 'Qt6Core'),
    @('Qt6Quick.dll', 'Qt6Quick'),
    @('Qt6QuickEffects.dll', 'Qt6QuickEffects (PreviewPanel MultiEffect)'),
    @('WebView2Loader.dll', 'WebView2Loader (Browser dock)'),
    @('web\browser-home.html', 'Browser home page (Browser dock)'),
    @('vst3-plugins\FerrousTestGain.vst3\Contents\x86_64-win\FerrousTestGain.vst3',
      'VST3 test bundle (VST3 dock search path)'),
    @('qml\QtQuick\Effects\qmldir', 'QtQuick.Effects QML module'),
    @('qml\QtQuick\Dialogs\qmldir', 'QtQuick.Dialogs QML module (Settings path browse)'),
    @('licenses\Qt-LGPL-3.0.txt', 'Qt LGPL-3.0 text'),
    @('licenses\Qt-GPL-3.0.txt', 'Qt GPL-3.0 text'),
    @('licenses\KDDockWidgets-LICENSE.txt', 'KDDockWidgets licence text'),
    @('THIRD-PARTY-NOTICES.md', 'THIRD-PARTY-NOTICES.md')
)) {
    Assert-StagedFile $Staging $required[0] $required[1]
}

$qmldirPath = Join-Path $Staging 'com\kdab\dockwidgets\qmldir'
$qmldirText = Get-Content -LiteralPath $qmldirPath -Raw
if ($qmldirText -match '(?m)^linktarget\s+(\S+)') {
    Write-Warning ("KDDW qmldir declares 'linktarget $($matches[1])'. " +
        'That is upstream; the QML plugin is optional because ferrous_qt links ' +
        'KDDockWidgets. The plugin DLL is still staged next to qmldir.')
}

# ---------------------------------------------------------------------------
# Launch from a disposable profile and verify the staged process
# ---------------------------------------------------------------------------

Write-Step 'Launching the staged executable from a temporary clean profile'
$evidenceDir = Join-Path $OutputDir 'verify'
$evidence = Invoke-StagedLaunchCheck -StagingDir $Staging -EvidenceDir $evidenceDir
Write-Host "  process stayed alive (pid $($evidence.Pid))"
Write-Host "  KDDW runtime: $($evidence.KddwModule)"
Write-Host "  FFI runtime : $($evidence.FfiModule)"
Write-Host "  TikTok FFI  : staged with the FFI payload"
Write-Host "  VST3 FFI    : staged with the FFI payload"
Write-Host "  Config FFI  : staged with the FFI payload"
Write-Host "  OBS import  : staged with the FFI payload"
Write-Host "  Pre-flight  : staged with the FFI payload"
Write-Host "  Diagnostics : staged with the FFI payload"
Write-Host "  Migration   : staged with the FFI payload"
Write-Host "  Virtual cam : ferrous_vcam.dll staged (needs regsvr32, see installer)"
Write-Host "  OBS host    : ferrous-obs-host.exe staged beside the shell"
Write-Host "  Remote      : staged with the FFI payload"
Write-Host "  KDDW qmldir : $($evidence.KddwQmlFrom)"
if ($evidence.KddwQmlFrom -ne 'staging') {
    Write-Host ('  note: this dev build still resolves com.kdab.dockwidgets ' +
        'through its compile-time KDDW_QML_IMPORT_DIR fallback; the staged ' +
        'module is present and checked. A clean machine has no such fallback.')
}
Write-Host "  Qt log      : $($evidence.LogPath)"

# ---------------------------------------------------------------------------
# Zip
# ---------------------------------------------------------------------------

$version = 'dev'
$cargoToml = Join-Path $RepoRoot 'Cargo.toml'
if (Test-Path -LiteralPath $cargoToml) {
    $match = Select-String -Path $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' |
        Select-Object -First 1
    if ($match) {
        $version = $match.Matches[0].Groups[1].Value
    }
}

$zipPath = Join-Path $OutputDir "FerrousStudio-Qt-$version-win64.zip"
if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}

Write-Step "Zipping $Staging"
Compress-Archive -Path (Join-Path $Staging '*') -DestinationPath $zipPath `
    -CompressionLevel Optimal -Force
if (-not (Test-Path -LiteralPath $zipPath)) {
    throw "Compress-Archive did not create $zipPath"
}
$zipSizeMb = [math]::Round((Get-Item -LiteralPath $zipPath).Length / 1MB, 1)
$folderSizeMb = [math]::Round(((Get-ChildItem -LiteralPath $Staging -Recurse -File |
    Measure-Object -Property Length -Sum).Sum) / 1MB, 1)

Write-Host ''
Write-Host 'Qt shell package ready' -ForegroundColor Green
Write-Host "  folder : $Staging"
Write-Host "  folder size: $folderSizeMb MB"
Write-Host "  zip    : $zipPath"
Write-Host "  zip size   : $zipSizeMb MB"
Write-Host "  verify : $evidenceDir"
Write-Host "  deploy log: $windeployLog"
