#requires -Version 5.1
<#
.SYNOPSIS
    Audit a staged Qt payload against installer/payload.manifest.json.

.DESCRIPTION
    Run after tools/package-qt.ps1 has staged a folder (package-qt.ps1 calls it
    before zipping) or against any existing payload:

      pwsh -NoProfile -File tools/check-payload.ps1 `
        -PayloadDir target\qt-package\FerrousStudio-Qt

    It fails, naming the file and the reason, when:

      - a file the manifest requires is missing, empty or a directory;
      - the payload contains *.pdb/*.lib/*.exp/*.ilk or a build directory;
      - a DLL is neither declared in the manifest nor matched by an
        allowedDllRules entry (so an accidental FFI or SDK DLL cannot ride
        along unnoticed);
      - ferrous_qt.exe, every staged ferrous_*_ffi.dll, ferrous_vcam.dll or
        ferrous-obs-host.exe imports a DLL that is neither beside the shell nor
        resolvable from %SystemRoot%\System32 (API-set contracts excepted);
      - a GPL-only Qt module (Charts, Quick3D, Graphs, Virtual Keyboard,
        Timeline, Lottie) is staged;
      - a bundled component's licence text is missing, truncated or the wrong
        text (Qt LGPL/GPL, KDDockWidgets, FFmpeg, WebView2, MIT/Apache).

    Imports are read with dumpbin /dependents when MSVC tools are on PATH,
    otherwise with llvm-readobj --coff-imports. Read-only: no writes, no cargo,
    no cmake, no network.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PayloadDir,
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot),
    [string]$ManifestPath,
    [string]$ImportTool,
    [string]$SystemRoot = $env:SystemRoot
)

$ErrorActionPreference = 'Stop'

$PayloadDir = [IO.Path]::GetFullPath($PayloadDir)
$RepoRoot = [IO.Path]::GetFullPath($RepoRoot)
if (-not $ManifestPath) {
    $ManifestPath = Join-Path (Join-Path $RepoRoot 'installer') 'payload.manifest.json'
}

. (Join-Path $PSScriptRoot 'payload-manifest.ps1')

if (-not (Test-Path -LiteralPath $PayloadDir)) {
    throw "Payload directory not found: $PayloadDir"
}
$manifest = Import-PayloadManifest -Path $ManifestPath

$problems = New-Object System.Collections.Generic.List[string]

# ---------------------------------------------------------------------------
# Inventory
# ---------------------------------------------------------------------------

$allFiles = @(Get-ChildItem -LiteralPath $PayloadDir -Recurse -File -Force -ErrorAction Stop)
$byRelative = @{}
foreach ($file in $allFiles) {
    $relative = $file.FullName.Substring($PayloadDir.Length).TrimStart('\', '/') -replace '\\', '/'
    $byRelative[$relative.ToLowerInvariant()] = [pscustomobject]@{
        Relative = $relative
        File = $file
    }
}
if ($allFiles.Count -eq 0) {
    throw "Payload is empty: $PayloadDir"
}

$totalBytes = ($allFiles | Measure-Object -Property Length -Sum).Sum
$dlls = @($allFiles | Where-Object { $_.Extension -ieq '.dll' } |
    ForEach-Object { $_.FullName.Substring($PayloadDir.Length).TrimStart('\', '/') -replace '\\', '/' } |
    Sort-Object)

# ---------------------------------------------------------------------------
# 1. Every manifest file present and non-empty
# ---------------------------------------------------------------------------

foreach ($entry in @($manifest.files)) {
    $key = ([string]$entry.path).ToLowerInvariant()
    if (-not $byRelative.ContainsKey($key)) {
        $kind = if ($entry.stagedBy -eq 'windeployqt') { 'Qt deployment' } else { 'packaging' }
        $problems.Add("missing $($entry.path) ($kind; manifest lists it)")
        continue
    }
    $item = $byRelative[$key].File
    if ($item.Length -eq 0) {
        $problems.Add("empty $($entry.path)")
    }
}

# ---------------------------------------------------------------------------
# 2. Forbidden build artefacts
# ---------------------------------------------------------------------------

$forbiddenExtensions = @($manifest.forbiddenExtensions | ForEach-Object { [string]$_ })
$forbiddenDirectories = @($manifest.forbiddenDirectories | ForEach-Object { [string]$_ })
foreach ($file in $allFiles) {
    $relative = $file.FullName.Substring($PayloadDir.Length).TrimStart('\', '/')
    $extension = $file.Extension
    if ($forbiddenExtensions -contains $extension) {
        $problems.Add("forbidden build artefact in payload: $relative")
        continue
    }
    foreach ($dir in $forbiddenDirectories) {
        if ($relative -match ('(^|\\)' + [regex]::Escape($dir) + '(\\|$)')) {
            $problems.Add("forbidden directory in payload: $relative")
            break
        }
    }
}

# ---------------------------------------------------------------------------
# 3. No undeclared DLL
# ---------------------------------------------------------------------------

$declaredDlls = @{}
foreach ($entry in @($manifest.files)) {
    $declaredDlls[([string]$entry.path).ToLowerInvariant()] = [string]$entry.stagedBy
}
$rules = @($manifest.allowedDllRules | ForEach-Object {
        [pscustomobject]@{
            Regex = [regex]::new([string]$_.pattern)
            Reason = [string]$_.reason
        }
    })
foreach ($dll in $dlls) {
    $key = $dll.ToLowerInvariant()
    if ($declaredDlls.ContainsKey($key)) {
        continue
    }
    $matched = $false
    foreach ($rule in $rules) {
        if ($rule.Regex.IsMatch($dll)) {
            $matched = $true
            break
        }
    }
    if (-not $matched) {
        $problems.Add(("undeclared DLL in payload: $dll (add it to installer/payload.manifest.json " +
                'or to allowedDllRules with a reason)'))
    }
}

# ---------------------------------------------------------------------------
# 4. GPL-only Qt modules
# ---------------------------------------------------------------------------

if ($manifest.forbiddenQtModules) {
    $dllPattern = [regex]::new([string]$manifest.forbiddenQtModules.dllPattern)
    $qmlPattern = [regex]::new([string]$manifest.forbiddenQtModules.qmlPattern)
    foreach ($file in $allFiles) {
        $relative = $file.FullName.Substring($PayloadDir.Length).TrimStart('\', '/') -replace '\\', '/'
        if ($dllPattern.IsMatch($relative) -or $qmlPattern.IsMatch($relative)) {
            $problems.Add("GPL-only Qt module staged: $relative ($($manifest.forbiddenQtModules.reason))")
        }
    }
}

# ---------------------------------------------------------------------------
# 5. Import closure of the shell and the FFI/runtime DLLs
# ---------------------------------------------------------------------------

function Find-ImportTool {
    param([string]$Explicit)
    if ($Explicit) {
        if (-not (Test-Path -LiteralPath $Explicit)) {
            throw "Import tool not found: $Explicit"
        }
        $leaf = Split-Path -Leaf $Explicit
        return [pscustomobject]@{
            Kind = if ($leaf -match 'dumpbin') { 'dumpbin' } else { 'llvm' }
            Path = $Explicit
        }
    }
    $onPath = Get-Command dumpbin.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) {
        return [pscustomobject]@{ Kind = 'dumpbin'; Path = $onPath.Source }
    }
    $onPath = Get-Command llvm-readobj.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) {
        return [pscustomobject]@{ Kind = 'llvm'; Path = $onPath.Source }
    }
    # A direct VS install may not have vcvars imported (for example when the
    # check runs standalone). Look for dumpbin under the MSVC tools directories.
    $roots = @(
        (Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Microsoft Visual Studio'),
        (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio')
    )
    foreach ($root in $roots) {
        if ($root -and (Test-Path -LiteralPath $root)) {
            $hit = Get-ChildItem -LiteralPath $root -Recurse -File -Filter 'dumpbin.exe' `
                        -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match '\\bin\\Hostx64\\x64\\dumpbin\.exe$' } |
                Select-Object -First 1
            if ($hit) {
                return [pscustomobject]@{ Kind = 'dumpbin'; Path = $hit.FullName }
            }
        }
    }
    throw ('No import reader found: put dumpbin (vcvars64.bat) or llvm-readobj on PATH, ' +
        'or pass -ImportTool.')
}

function Get-PeImports {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)]$Tool
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        return @()
    }
    if ($Tool.Kind -eq 'dumpbin') {
        $output = & $Tool.Path /nologo /dependents $Path 2>&1
    } else {
        $output = & $Tool.Path --coff-imports $Path 2>&1
    }
    if ($LASTEXITCODE -ne 0) {
        throw "Could not read imports from $Path ($($Tool.Path) exited $LASTEXITCODE): $output"
    }
    $names = New-Object System.Collections.Generic.List[string]
    foreach ($line in @($output)) {
        if ($Tool.Kind -eq 'dumpbin') {
            $match = [regex]::Match([string]$line, '^\s+([A-Za-z0-9_.\-]+\.dll)\s*$')
        } else {
            $match = [regex]::Match([string]$line, '^\s*Name:\s*([A-Za-z0-9_.\-]+\.dll)\s*$')
        }
        if ($match.Success) {
            $name = $match.Groups[1].Value
            if (-not ($names -contains $name)) {
                $names.Add($name)
            }
        }
    }
    return @($names)
}

function Test-SystemDll {
    param([string]$Name, [string]$Root)
    # API-set contracts are resolved by the loader and have no file in
    # System32 on a modern Windows; treat them as system-provided.
    if ($Name -match '^(api-ms-win-|ext-ms-)') {
        return $true
    }
    if (-not $Root) {
        return $false
    }
    return (Test-Path -LiteralPath (Join-Path (Join-Path $Root 'System32') $Name))
}

$reader = Find-ImportTool -Explicit $ImportTool
$importers = New-Object System.Collections.Generic.List[string]
$importers.Add([string]$manifest.executable)
foreach ($dll in $dlls) {
    $leaf = Split-Path -Leaf $dll
    if ($leaf -match '^ferrous_.*ffi\.dll$' -or $leaf -ieq 'ferrous_vcam.dll') {
        $importers.Add($dll)
    }
}
if ($byRelative.ContainsKey('ferrous-obs-host.exe')) {
    $importers.Add('ferrous-obs-host.exe')
}

$importEvidence = New-Object System.Collections.Generic.List[string]
foreach ($importer in $importers) {
    $importerPath = Join-Path $PayloadDir ($importer -replace '/', '\')
    if (-not (Test-Path -LiteralPath $importerPath)) {
        # A missing required importer is already reported above.
        continue
    }
    $imports = @(Get-PeImports -Path $importerPath -Tool $reader)
    if ($imports.Count -eq 0) {
        $problems.Add("$importer reports no imports; the import reader returned nothing usable")
        continue
    }
    $importEvidence.Add(("{0}: {1} imports" -f $importer, $imports.Count))
    foreach ($import in $imports) {
        $rootPayload = Join-Path $PayloadDir $import
        if (Test-Path -LiteralPath $rootPayload) {
            continue
        }
        if (Test-SystemDll -Name $import -Root $SystemRoot) {
            continue
        }
        $problems.Add(("$importer imports $import, which is neither beside the shell nor in " +
                "$SystemRoot\System32"))
    }
}

# ---------------------------------------------------------------------------
# 6. Licences
# ---------------------------------------------------------------------------

$licenceChecks = [ordered]@{
    'licenses/Qt-LGPL-3.0.txt' = 'GNU LESSER GENERAL PUBLIC LICENSE'
    'licenses/Qt-GPL-3.0.txt' = 'GNU GENERAL PUBLIC LICENSE'
    'licenses/KDDockWidgets-LICENSES/GPL-2.0-only.txt' = 'GNU GENERAL PUBLIC LICENSE'
    'licenses/KDDockWidgets-LICENSES/GPL-3.0-only.txt' = 'GNU GENERAL PUBLIC LICENSE'
    'licenses/ffmpeg-LICENSE.txt' = 'GNU GENERAL PUBLIC LICENSE'
}
foreach ($relative in $licenceChecks.Keys) {
    $path = Join-Path $PayloadDir ($relative -replace '/', '\')
    if (-not (Test-Path -LiteralPath $path)) {
        $problems.Add("licence text missing: $relative")
        continue
    }
    $text = Get-Content -LiteralPath $path -Raw
    if ($text.Length -lt 1000) {
        $problems.Add("licence text is truncated: $relative ($($text.Length) bytes)")
    } elseif ($text -notmatch [regex]::Escape($licenceChecks[$relative])) {
        $problems.Add("licence text is not $($licenceChecks[$relative]): $relative")
    }
}
foreach ($licence in @($manifest.licences)) {
    $path = Join-Path $PayloadDir ([string]$licence.file -replace '/', '\')
    if (-not (Test-Path -LiteralPath $path)) {
        $problems.Add("licence file for '$($licence.id)' is missing: $($licence.file)")
    } elseif ((Get-Item -LiteralPath $path).Length -lt 200) {
        $problems.Add("licence file for '$($licence.id)' is empty or truncated: $($licence.file)")
    }
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

$sizeMb = [math]::Round($totalBytes / 1MB, 1)
Write-Host "payload : $PayloadDir"
Write-Host ("files   : {0} ({1} MB)" -f $allFiles.Count, $sizeMb)
Write-Host ("DLLs    : {0}" -f $dlls.Count)
foreach ($dll in $dlls) {
    Write-Host "          $dll"
}
Write-Host ("imports : read with {0}" -f $reader.Path)
foreach ($line in $importEvidence) {
    Write-Host "          $line"
}
foreach ($entry in @($manifest.files | Where-Object { $_.installerAction })) {
    Write-Host ("install : {0} -> {1} (installer, machine-wide)" -f $entry.path, $entry.installerAction)
}
Write-Host ("licences: {0} declared" -f @($manifest.licences).Count)

if ($problems.Count -gt 0) {
    $message = "payload check failed ($($problems.Count) problem(s)):`n" +
        (($problems | ForEach-Object { '  - ' + $_ }) -join "`n")
    throw $message
}

Write-Host 'payload check passed: manifest complete, no undeclared DLL, imports resolved, licences present.'
