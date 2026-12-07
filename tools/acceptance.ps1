# Ferrous Studio acceptance bundle.
#
# One command that runs the release evidence stages and writes one report, so "is this build
# acceptable" is a single run: <OutDir>\acceptance.json (ferrous.acceptance v1), acceptance.md
# (stage table + explicit gates + what is not proven), and the stage logs under <OutDir>\logs\.
#
# Stages, in dependency order:
#   1 tests          cargo test --workspace --release; cargo clippy ...; cargo fmt --check
#   2 pipeline-budget tools/pipeline-budget.ps1 (six scenes, PASS line, work means)
#   3 verify         <shell> --verify --verify-dir <OutDir>\verify (+ --verify-restore);
#                    refuses a live ferrous_qt and takes the verify lane lock
#   4 soak-app       tools/soak-app.ps1 (30 min Full; skipped in Quick unless -IncludeSoak)
#   5 soak-link      tools/link-idle-check.ps1 -Mode overload and -Mode idle
#   6 package        tools/package-qt.ps1 (optionally -Sign); zip/exe hashes
#   7 installer      ISCC installer/FerrousQt.iss; Setup hash, or PARTIAL when Inno is absent
#   8 payload-audit  tools/check-payload-parity.ps1 and tools/check-payload.ps1
#
# Modes:
#   -Mode Full    every stage (default). Refuses a dirty working tree unless -AllowDirty (the diff
#                 is recorded). This is the release evidence bundle.
#   -Mode Quick   tests + verify (the cheap gate tier, ~15 min on a warm tree). -IncludeSoak adds
#                 the 5-minute soak-app. Quick is not release evidence.
#   -Stage NAME   run one stage, or resume that stage into an existing -OutDir bundle (same commit).
#   -From/-To     a contiguous range in the stage order.
#
# Fail fast only where a later stage needs a missing artifact; otherwise every stage that can run
# runs, and the rest is SKIPPED/PARTIAL with the reason. The two-machine and clean-VM checklist
# items are always OWED, never PASS.
#
# Output:
#   <OutDir>\acceptance.json   ferrous.acceptance v1
#   <OutDir>\acceptance.md     the table, gates, hashes, not-proven
#   <OutDir>\logs\*.log        per-stage and per-command logs
#   <OutDir>\verify\           the --verify screenshots/profile/log
#   <OutDir>\soak\             the soak.json/md/samples + compare
#   <OutDir>\link\             overload.json / idle.json
#   <OutDir>\package\          the staged payload, zip and Setup
#
# Exit codes:
#   0  PASS     every stage in this scope passed
#   1  FAIL     a stage failed
#   2  PARTIAL  a stage was skipped/partial (evidence incomplete); not release-acceptable
#   3  REFUSED  dirty Full tree, another shell, an existing bundle, an unsafe path, bad input
#
# -SelfTest is a validation hook: it runs two fake stages (one PASS, one FAIL) through the same
# runner/report and never touches the real tools. Use it to prove the report and exit code.
#
# Usage:
#   pwsh -File tools/acceptance.ps1 -DryRun
#   pwsh -File tools/acceptance.ps1 -DryRun -Mode Quick
#   pwsh -File tools/acceptance.ps1 -Mode Full
#   pwsh -File tools/acceptance.ps1 -Mode Full -Sign -Baseline D:\soak\accepted\soak.json
#   pwsh -File tools/acceptance.ps1 -Mode Quick -IncludeSoak
#   pwsh -File tools/acceptance.ps1 -Stage verify -OutDir target\acceptance\2026-12-08
#   pwsh -File tools/acceptance.ps1 -From package -To payload-audit -Mode Full
#   pwsh -File tools/acceptance.ps1 -SelfTest -Stage selftest-pass -OutDir $env:TEMP\acc-selftest

#Requires -Version 7.0

[CmdletBinding()]
param(
    [ValidateSet("Full", "Quick")][string]$Mode = "Full",

    # Run one stage, or resume it into an existing -OutDir bundle.
    [ValidateSet("tests", "pipeline-budget", "verify", "soak-app", "soak-link", "package",
        "installer", "payload-audit", "selftest-pass", "selftest-fail")]
    [string]$Stage = "",

    [ValidateSet("tests", "pipeline-budget", "verify", "soak-app", "soak-link", "package",
        "installer", "payload-audit", "selftest-pass", "selftest-fail")]
    [string]$From = "",

    [ValidateSet("tests", "pipeline-budget", "verify", "soak-app", "soak-link", "package",
        "installer", "payload-audit", "selftest-pass", "selftest-fail")]
    [string]$To = "",

    # Bundle folder. Empty = target\acceptance\<mode>-<stamp>. Relative paths resolve against the
    # repo root. A path under release\ or dist\ is refused.
    [string]$OutDir = "",

    # Accepted soak baseline for the soak-app comparison.
    [string]$Baseline = "",

    # Add the soak-app stage to Quick.
    [switch]$IncludeSoak,

    # Sign the staged payload in package-qt. The Setup is compiled after that and stays unsigned
    # unless ferrous-sign.ps1 Sign -SetupOnly is run separately; the report states which.
    [switch]$Sign,
    [string]$SignThumbprint = "",
    [string]$TimestampUrl = "http://timestamp.digicert.com",
    [switch]$SignAllowUntrusted,

    # The shell the verify (and soak-app) stages exercise. Default the build tree; pass the staged
    # payload after packaging for packaged-payload verify evidence.
    [string]$VerifyExe = "ui-qt\build\ferrous_qt.exe",

    # Soak length. 0 = 30 min in Full, 5 min in Quick.
    [ValidateRange(0, 600)][int]$SoakMinutes = 0,

    # Package output. Empty = <OutDir>\package. A path under release\ or dist\ is refused.
    [string]$PackageOutput = "",

    # ISCC.exe. Empty = PATH, then the usual Inno Setup 6 locations.
    [string]$InnoPath = "",

    # Full mode only: allow a dirty tree and record the diff.
    [switch]$AllowDirty,

    # Print the full plan (commands, artifacts, pass rules, durations) and execute nothing.
    [switch]$DryRun,

    # Validation hook: run selftest-pass / selftest-fail through the real stage runner.
    [switch]$SelfTest
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

$RepoRoot = Split-Path -Parent $PSScriptRoot
$PwshPath = (Get-Command pwsh -ErrorAction SilentlyContinue | Select-Object -First 1)
$Pwsh = if ($PwshPath) { $PwshPath.Source } else { (Get-Process -Id $PID).Path }
$GitPath = Get-Command git.exe -ErrorAction SilentlyContinue | Select-Object -First 1
$Git = if ($GitPath) { $GitPath.Source } else { "" }

$script:StageOrder = @("tests", "pipeline-budget", "verify", "soak-app", "soak-link", "package",
    "installer", "payload-audit")
$script:QuickStages = @("tests", "verify")
$script:NeedsShell = @("verify", "soak-app", "package")
$script:Results = [System.Collections.Generic.List[object]]::new()
$script:SelfTest = [bool]$SelfTest
$script:SignRequested = [bool]$Sign
$script:StartedAt = Get-Date
$script:RunLock = $null
$script:VerifyLock = $null
$script:LogsDir = ""
$script:VerifyDir = ""
$script:SoakDir = ""
$script:LinkDir = ""
$script:PackageOutputPath = ""
$script:VerifyExePath = ""
$script:BaselinePath = ""
$script:Commit = [ordered]@{}
$script:Dirty = $false
$script:DirtyLines = @()
$script:PrioredReport = $null

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Add-NoteLine([string]$Message) {
    Write-Host "note: $Message" -ForegroundColor DarkYellow
}

function Get-FullPath([string]$Value, [string]$Base = "") {
    if ([System.IO.Path]::IsPathRooted($Value)) {
        return [System.IO.Path]::GetFullPath($Value)
    }
    if (-not $Base) { $Base = $RepoRoot }
    return [System.IO.Path]::GetFullPath((Join-Path $Base $Value))
}

function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

function Get-Sha256([string]$Path) {
    try {
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
    } catch {
        return $null
    }
}

function Get-FileArtifact([string]$Role, [string]$Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    $item = Get-Item -LiteralPath $Path
    return [ordered]@{
        role   = $Role
        path   = $item.FullName
        bytes  = [long]$item.Length
        sha256 = Get-Sha256 $item.FullName
    }
}

function Get-SignatureInfo([string]$Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    try {
        $sig = Get-AuthenticodeSignature -LiteralPath $Path
        return [ordered]@{
            path          = (Get-Item -LiteralPath $Path).FullName
            status        = [string]$sig.Status
            statusMessage = [string]$sig.StatusMessage
            signer        = if ($sig.SignerCertificate) { [string]$sig.SignerCertificate.Subject } else { $null }
            thumbprint    = if ($sig.SignerCertificate) { [string]$sig.SignerCertificate.Thumbprint } else { $null }
            timeStamper   = if ($sig.TimeStamperCertificate) { [string]$sig.TimeStamperCertificate.Subject } else { $null }
        }
    } catch {
        return [ordered]@{ path = $Path; status = "unknown"; statusMessage = $_.Exception.Message; signer = $null; thumbprint = $null; timeStamper = $null }
    }
}

function Test-Signed($Signature) {
    return ($null -ne $Signature -and [string]$Signature.status -ne "NotSigned")
}

function Test-Field($Object, [string]$Name) {
    if ($null -eq $Object) { return $false }
    if ($Object -is [System.Collections.IDictionary]) { return $Object.Contains($Name) }
    return $null -ne $Object.PSObject.Properties[$Name]
}

function Assert-SafeOutputPath([string]$Path, [string]$What) {
    $full = Get-FullPath $Path
    foreach ($rootName in @("release", "dist")) {
        $root = Join-Path $RepoRoot $rootName
        if ($full -eq $root -or $full.StartsWith($root + [System.IO.Path]::DirectorySeparatorChar,
                [System.StringComparison]::OrdinalIgnoreCase)) {
            throw ("refusing {0} under {1}\: {2}" -f $What, $rootName, $full)
        }
    }
    return $full
}

function Get-GitText([string[]]$Arguments) {
    if (-not $Git) { return "" }
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $output = & $Git -C $RepoRoot @Arguments 2>$null
        return (@($output) -join "`n").Trim()
    } catch {
        return ""
    } finally {
        $ErrorActionPreference = $previous
    }
}

function Get-GitCode([string[]]$Arguments) {
    if (-not $Git) { return -1 }
    try {
        $null = & $Git -C $RepoRoot @Arguments 2>$null
        return [int]$LASTEXITCODE
    } catch {
        return -1
    }
}

function Get-CommitInfo {
    if (-not $Git) {
        return [ordered]@{ id = "unknown"; short = "unknown"; branch = "unknown"; dirty = "unknown" }
    }
    $id = Get-GitText @("rev-parse", "HEAD")
    $branch = Get-GitText @("branch", "--show-current")
    $describe = Get-GitText @("describe", "--tags", "--always", "--dirty")
    return [ordered]@{
        id      = $(if ($id) { $id } else { "unknown" })
        short   = $(if ($id) { $id.Substring(0, [Math]::Min(12, $id.Length)) } else { "unknown" })
        branch  = $(if ($branch) { $branch } else { "detached" })
        describe = $(if ($describe) { $describe } else { $null })
    }
}

function Get-DirtyLines {
    if (-not $Git) { return @() }
    $lines = & $Git -C $RepoRoot status --porcelain 2>$null
    return @($lines | Where-Object { $_.Trim().Length -gt 0 })
}

function Get-WorkingTreeEvidence([string]$StatusPath, [string]$DiffPath) {
    $untracked = @()
    if ($Git) {
        $untracked = @(& $Git -C $RepoRoot ls-files --others --exclude-standard 2>$null)
    }
    $statusText = (($script:DirtyLines -join "`n") + "`n`n# untracked`n" + (($untracked | ForEach-Object { "?? $_" }) -join "`n") + "`n")
    [System.IO.File]::WriteAllText($StatusPath, $statusText, $Utf8NoBom)
    $diffText = ""
    if ($Git) {
        $diffText = (@(& $Git -C $RepoRoot diff HEAD -- . 2>$null) -join "`n")
    }
    if ($untracked.Count -gt 0) {
        $diffText += "`n# untracked files are not in git diff; see dirty-status.txt`n" +
            (($untracked | ForEach-Object { "#   $_" }) -join "`n")
    }
    [System.IO.File]::WriteAllText($DiffPath, $diffText, $Utf8NoBom)
    return [ordered]@{
        statusPath = $StatusPath
        statusSha256 = Get-Sha256 $StatusPath
        diffPath = $DiffPath
        diffSha256 = Get-Sha256 $DiffPath
        diffBytes = (Get-Item -LiteralPath $DiffPath).Length
    }
}

function Get-SelectedStages {
    $all = if ($SelfTest) { @("selftest-pass", "selftest-fail") } else { $script:StageOrder }

    if ($Stage -and ($From -or $To)) {
        throw "-Stage cannot be combined with -From/-To"
    }
    if ($SelfTest -and -not $Stage -and -not $From -and -not $To) {
        return @("selftest-pass", "selftest-fail")
    }
    if ($Stage) {
        if ($SelfTest -and $Stage -notin @("selftest-pass", "selftest-fail")) {
            throw "-SelfTest only accepts selftest-pass/selftest-fail stages"
        }
        if (-not $SelfTest -and $Stage -in @("selftest-pass", "selftest-fail")) {
            throw "selftest stages require -SelfTest"
        }
        return @($Stage)
    }
    if ($From -or $To) {
        $start = if ($From) { [Array]::IndexOf($all, $From) } else { 0 }
        $end = if ($To) { [Array]::IndexOf($all, $To) } else { $all.Count - 1 }
        if ($start -lt 0) { throw "-From '$From' is not a stage" }
        if ($end -lt 0) { throw "-To '$To' is not a stage" }
        if ($end -lt $start) { throw "-To must not precede -From" }
        $selected = @($all[$start..$end])
        if (-not $SelfTest -and $Mode -eq "Quick") {
            $selected = @($selected | Where-Object { $script:QuickStages -contains $_ -or ($IncludeSoak -and $_ -eq "soak-app") })
        }
        if ($selected.Count -eq 0) { throw "the range has no stages in the Quick subset; use -Mode Full" }
        return $selected
    }
    if ($Mode -eq "Full") { return $script:StageOrder }
    $selected = @($script:QuickStages)
    if ($IncludeSoak) {
        $idx = [Array]::IndexOf($selected, "verify")
        $withSoak = @()
        for ($i = 0; $i -lt $selected.Count; $i++) {
            $withSoak += $selected[$i]
            if ($i -eq $idx) { $withSoak += "soak-app" }
        }
        $selected = $withSoak
    }
    return $selected
}

function Get-InnoCompiler {
    if ($InnoPath) {
        $full = Get-FullPath $InnoPath
        if (Test-Path -LiteralPath $full -PathType Leaf) { return $full }
        return $null
    }
    $command = Get-Command ISCC.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) { return $command.Source }
    foreach ($candidate in @(
            "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
            "C:\Program Files\Inno Setup 6\ISCC.exe",
            (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"))) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) { return $candidate }
    }
    return $null
}

function Get-CargoVersion {
    $toml = Join-Path $RepoRoot "Cargo.toml"
    if (Test-Path -LiteralPath $toml) {
        $match = Select-String -LiteralPath $toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
        if ($match) { return $match.Matches[0].Groups[1].Value }
    }
    return "dev"
}

function Get-StageMinutes {
    if ($SoakMinutes -gt 0) { return $SoakMinutes }
    if ($Mode -eq "Quick") { return 5 }
    return 30
}

function Get-StageInfo([string]$Name) {
    $verifyDir = if ($script:VerifyDir) { $script:VerifyDir } else { "<OutDir>\verify" }
    $packageOut = if ($script:PackageOutputPath) { $script:PackageOutputPath } else { "<OutDir>\package" }
    $verifyExe = if ($script:VerifyExePath) { $script:VerifyExePath } else { $VerifyExe }
    switch ($Name) {
        "tests" {
            return [ordered]@{
                title = "Source gates"
                command = "cargo test --workspace --release; cargo clippy --workspace --all-targets -- -D warnings; cargo fmt --all -- --check"
                artifact = "logs\tests.log"
                passRule = "all three commands exit 0"
                duration = "4-10 min"
                timeout = 3600
            }
        }
        "pipeline-budget" {
            return [ordered]@{
                title = "Pipeline budget"
                command = "pwsh -File tools/pipeline-budget.ps1"
                artifact = "logs\pipeline-budget.log"
                passRule = "exit 0 and PASS: no regressions in 6 scene(s)"
                duration = "~5 min"
                timeout = 1800
            }
        }
        "verify" {
            return [ordered]@{
                title = "Full --verify"
                command = "$verifyExe --verify --verify-dir $verifyDir; $verifyExe --verify-restore --verify-dir $verifyDir"
                artifact = "logs\verify.log; verify\ (screenshots)"
                passRule = "exit 0; failures=0; RESULT=PASS; verify done; >=10 screenshots; restore recorded"
                duration = "8-12 min"
                timeout = 2400
            }
        }
        "soak-app" {
            $minutes = Get-StageMinutes
            return [ordered]@{
                title = "Qt daily-driver soak"
                command = "pwsh -File tools/soak-app.ps1 -Minutes $minutes -OutDir $($script:SoakDir) -Exe $verifyExe -Keep"
                artifact = "soak\soak.json, soak.md, samples.csv"
                passRule = "exit 0 and soak.json verdict PASS; compare not REGRESSED"
                duration = "$minutes min"
                timeout = 7200
            }
        }
        "soak-link" {
            return [ordered]@{
                title = "Link idle/overload"
                command = "pwsh -File tools/link-idle-check.ps1 -Mode overload -OutDir $($script:LinkDir)\overload -Keep; pwsh -File tools/link-idle-check.ps1 -Mode idle -OutDir $($script:LinkDir)\idle -Keep"
                artifact = "link\overload\overload.json; link\idle\idle.json"
                passRule = "both modes exit 0 and JSON verdict PASS"
                duration = "~4 min"
                timeout = 1200
            }
        }
        "package" {
            $signText = if ($Sign) { " -Sign" } else { "" }
            return [ordered]@{
                title = "Qt payload + zip"
                command = "pwsh -File tools/package-qt.ps1 -OutputDir $packageOut$signText"
                artifact = "package\FerrousStudio-Qt-*-win64.zip; package\FerrousStudio-Qt\ferrous_qt.exe"
                passRule = "exit 0; zip + staged exe exist; launch summary alive"
                duration = "4-8 min"
                timeout = 3600
            }
        }
        "installer" {
            $iscc = Get-InnoCompiler
            $isccText = if ($iscc) { $iscc } else { "ISCC (not found)" }
            $version = Get-CargoVersion
            $stagedHint = Join-Path $packageOut "FerrousStudio-Qt"
            return [ordered]@{
                title = "Inno Setup"
                command = "$isccText /Q /O$packageOut /DAppVersion=$version /DQtPayload=$stagedHint installer\FerrousQt.iss"
                artifact = "package\FerrousStudio-Qt-$version-Setup.exe"
                passRule = "ISCC exit 0 and Setup exists; Inno absent = PARTIAL"
                duration = "~1 min"
                timeout = 900
            }
        }
        "payload-audit" {
            return [ordered]@{
                title = "Payload parity + audit"
                command = "pwsh -File tools/check-payload-parity.ps1; pwsh -File tools/check-payload.ps1 -PayloadDir $packageOut\FerrousStudio-Qt"
                artifact = "logs\payload-audit.log"
                passRule = "both commands exit 0"
                duration = "<1 min"
                timeout = 600
            }
        }
        "selftest-pass" {
            return [ordered]@{
                title = "Self-test PASS"
                command = "pwsh -Command Write-Output selftest-pass; exit 0"
                artifact = "logs\selftest-pass.log"
                passRule = "exit 0"
                duration = "<1 s"
                timeout = 60
            }
        }
        "selftest-fail" {
            return [ordered]@{
                title = "Self-test FAIL"
                command = "pwsh -Command Write-Output selftest-fail; exit 1"
                artifact = "logs\selftest-fail.log"
                passRule = "exit 1 (proves failure handling)"
                duration = "<1 s"
                timeout = 60
            }
        }
        default { throw "unknown stage: $Name" }
    }
}

function Get-StageIndex([string]$Name) {
    if ($SelfTest) { return ([Array]::IndexOf(@("selftest-pass", "selftest-fail"), $Name)) }
    return [Array]::IndexOf($script:StageOrder, $Name)
}

function New-StageResult([string]$Name) {
    $info = Get-StageInfo $Name
    return [ordered]@{
        index           = (Get-StageIndex $Name) + 1
        name            = $Name
        title           = $info.title
        state           = "SKIPPED"
        reason          = "not run"
        startedAt       = $null
        endedAt         = $null
        durationSeconds = $null
        command         = $info.command
        artifact        = $info.artifact
        passRule        = $info.passRule
        log             = (Join-Path $script:LogsDir "$Name.log")
        measured        = [ordered]@{}
        artifacts       = [System.Collections.Generic.List[object]]::new()
        notes           = [System.Collections.Generic.List[string]]::new()
    }
}

function Set-StageState($Result, [string]$State, [string]$Reason = "") {
    $Result.state = $State
    if ($Reason) { $Result.reason = $Reason }
}

function Add-StageNote($Result, [string]$Note) {
    $Result.notes.Add($Note)
}

function Add-StageArtifact($Result, [string]$Role, [string]$Path) {
    $artifact = Get-FileArtifact $Role $Path
    if ($null -ne $artifact) {
        $Result.artifacts.Add($artifact)
        return $artifact
    }
    return $null
}

function Add-LogText([string]$Path, [string]$Text) {
    try {
        Add-Content -LiteralPath $Path -Value $Text -Encoding utf8
    } catch { }
}

function Invoke-CommandLogged {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [Parameter(Mandatory)][string]$LogBase,
        [int]$TimeoutSeconds = 600,
        [hashtable]$Environment = $null,
        [string]$StageLog = ""
    )

    $outPath = "$LogBase.out.log"
    $errPath = "$LogBase.err.log"
    $argumentLine = ($Arguments | ForEach-Object { Quote-Arg $_ }) -join " "
    $started = Get-Date
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    $process = $null
    $exited = $false
    $timedOut = $false
    try {
        $params = @{
            FilePath               = $FilePath
            ArgumentList           = $argumentLine
            WorkingDirectory       = $RepoRoot
            PassThru               = $true
            RedirectStandardOutput = $outPath
            RedirectStandardError  = $errPath
            NoNewWindow            = $true
        }
        if ($Environment -and $Environment.Count -gt 0 -and
            (Get-Command Start-Process).Parameters.ContainsKey("Environment")) {
            $params.Environment = $Environment
            $process = Start-Process @params
        } elseif ($Environment -and $Environment.Count -gt 0) {
            $saved = @{}
            foreach ($key in $Environment.Keys) {
                $saved[$key] = [Environment]::GetEnvironmentVariable($key)
                [Environment]::SetEnvironmentVariable($key, $Environment[$key])
            }
            try { $process = Start-Process @params }
            finally {
                foreach ($key in $saved.Keys) {
                    [Environment]::SetEnvironmentVariable($key, $saved[$key])
                }
            }
        } else {
            $process = Start-Process @params
        }
        $exited = [bool]$process.WaitForExit($TimeoutSeconds * 1000)
        if (-not $exited) {
            $timedOut = $true
            try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch { }
            try { [void]$process.WaitForExit(10000) } catch { }
        }
    } catch {
        $timedOut = $false
        $exited = $true
        $startedText = $_.Exception.Message
        if ($StageLog) { Add-LogText $StageLog "command failed: $startedText" }
    } finally {
        $timer.Stop()
    }

    $stdout = ""
    $stderr = ""
    if (Test-Path -LiteralPath $outPath) {
        try { $stdout = [System.IO.File]::ReadAllText($outPath) } catch { $stdout = "" }
    }
    if (Test-Path -LiteralPath $errPath) {
        try { $stderr = [System.IO.File]::ReadAllText($errPath) } catch { $stderr = "" }
    }
    $exitCode = $null
    if ($process) {
        try { if ($process.HasExited) { $exitCode = [int]$process.ExitCode } } catch { }
    }
    $duration = [Math]::Round($timer.Elapsed.TotalSeconds, 2)
    $combined = $stdout.TrimEnd() + "`n" + $stderr.TrimEnd()
    if ($StageLog) {
        $header = "`n===== $FilePath $argumentLine`nexit=$exitCode timedOut=$timedOut duration=${duration}s`n"
        $tail = @(($combined -split "`r?`n") | Select-Object -Last 60)
        Add-LogText $StageLog ($header + ($tail -join "`n"))
    }
    return [pscustomobject]@{
        ExitCode = $exitCode
        TimedOut = $timedOut
        Duration = $duration
        Output   = $stdout
        Error    = $stderr
        Combined = $combined
        Command  = "$FilePath $argumentLine"
        OutPath  = $outPath
        ErrPath  = $errPath
        Started  = $started
    }
}

function Get-FirstMatch([string]$Text, [string]$Pattern) {
    $match = [regex]::Match($Text, $Pattern)
    if ($match.Success) { return $match }
    return $null
}

function Get-LastMatch([string]$Text, [string]$Pattern) {
    $matches = [regex]::Matches($Text, $Pattern)
    if ($matches.Count -gt 0) { return $matches[$matches.Count - 1] }
    return $null
}

# --- Stage implementations -------------------------------------------------

function Invoke-TestsStage($Result) {
    $commands = @(
        @{ Name = "cargo-test"; FilePath = "cargo"; Args = @("test", "--workspace", "--release"); Timeout = 3600 },
        @{ Name = "cargo-clippy"; FilePath = "cargo"; Args = @("clippy", "--workspace", "--all-targets", "--", "-D", "warnings"); Timeout = 2400 },
        @{ Name = "cargo-fmt"; FilePath = "cargo"; Args = @("fmt", "--all", "--", "--check"); Timeout = 300 }
    )
    $cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $cargo) {
        Set-StageState $Result "FAIL" "cargo is not on PATH"
        return
    }
    $allOk = $true
    $passed = 0
    $failed = 0
    $ignored = 0
    $commandResults = [System.Collections.Generic.List[object]]::new()
    foreach ($command in $commands) {
        $base = Join-Path $script:LogsDir ("tests-" + $command.Name)
        $res = Invoke-CommandLogged -FilePath $cargo.Source -Arguments $command.Args -LogBase $base `
            -TimeoutSeconds $command.Timeout -StageLog $Result.log
        $commandResults.Add([ordered]@{
                name = $command.Name
                command = $res.Command
                exitCode = $res.ExitCode
                timedOut = $res.TimedOut
                durationSeconds = $res.Duration
            })
        $text = $res.Combined
        if ($command.Name -eq "cargo-test") {
            foreach ($match in [regex]::Matches($text, 'test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored')) {
                $passed += [int]$match.Groups[1].Value
                $failed += [int]$match.Groups[2].Value
                $ignored += [int]$match.Groups[3].Value
            }
        }
        if ($res.TimedOut -or $res.ExitCode -ne 0) {
            $allOk = $false
            Add-StageNote $Result ("{0} failed (exit {1}{2})" -f $command.Name, $res.ExitCode, $(if ($res.TimedOut) { ", timed out" } else { "" }))
        }
    }
    $Result.measured.passed = $passed
    $Result.measured.failed = $failed
    $Result.measured.ignored = $ignored
    $Result.measured.commands = $commandResults
    if ($allOk) {
        Set-StageState $Result "PASS" "all three commands exited 0"
    } else {
        Set-StageState $Result "FAIL" "one or more source-gate commands failed"
    }
}

function Invoke-PipelineBudgetStage($Result) {
    $scriptPath = Join-Path $PSScriptRoot "pipeline-budget.ps1"
    if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        Set-StageState $Result "FAIL" "tools/pipeline-budget.ps1 is missing"
        return
    }
    $base = Join-Path $script:LogsDir "pipeline-budget"
    $res = Invoke-CommandLogged -FilePath $Pwsh -Arguments @("-NoProfile", "-File", $scriptPath) `
        -LogBase $base -TimeoutSeconds 1800 -StageLog $Result.log
    $text = $res.Combined
    $pass = Get-FirstMatch $text 'PASS: no regressions in (\d+) scene\(s\); ran in ([\d.]+) s'
    $workMeans = [ordered]@{}
    foreach ($line in ($text -split "`r?`n")) {
        $match = [regex]::Match($line, '^\s+(\S+)\s+work\s+([0-9.]+)\s+ms\b')
        if ($match.Success) {
            $workMeans[$match.Groups[1].Value] = [double]$match.Groups[2].Value
        }
    }
    $scenes = if ($pass) { [int]$pass.Groups[1].Value } else { $workMeans.Count }
    $seconds = if ($pass) { [double]$pass.Groups[2].Value } else { $null }
    $Result.measured.exitCode = $res.ExitCode
    $Result.measured.timedOut = $res.TimedOut
    $Result.measured.durationSeconds = $res.Duration
    $Result.measured.scenes = $scenes
    $Result.measured.passLine = if ($pass) { $pass.Value } else { $null }
    $Result.measured.runSeconds = $seconds
    $Result.measured.workMeanMs = $workMeans
    if ($res.ExitCode -eq 0 -and $pass -and $scenes -eq 6) {
        Set-StageState $Result "PASS" ("six scenes; " + $pass.Value)
    } elseif ($res.ExitCode -eq 2) {
        Set-StageState $Result "FAIL" "pipeline-budget reported a regression (exit 2)"
    } else {
        Set-StageState $Result "FAIL" ("pipeline-budget did not print the six-scene PASS line (exit {0})" -f $res.ExitCode)
    }
}

function Invoke-VerifyStage($Result) {
    $exe = $script:VerifyExePath
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        Set-StageState $Result "FAIL" "verify exe not found: $exe"
        return
    }
    $live = @(Get-Process -Name "ferrous_qt" -ErrorAction SilentlyContinue)
    $exeName = [System.IO.Path]::GetFileNameWithoutExtension($exe)
    if ($exeName -and $exeName -ne "ferrous_qt") {
        $live += @(Get-Process -Name $exeName -ErrorAction SilentlyContinue)
    }
    if ($live.Count -gt 0) {
        Set-StageState $Result "FAIL" ("another shell is live ({0}); close it before --verify" -f (($live | ForEach-Object { $_.Id }) -join ", "))
        return
    }

    $lockPath = Join-Path $env:TEMP "ferrous-qt-verify.lock"
    try {
        $script:VerifyLock = [System.IO.File]::Open($lockPath, [System.IO.FileMode]::OpenOrCreate,
            [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
        $lockBytes = [System.Text.Encoding]::UTF8.GetBytes("pid=$PID started=$(Get-Date -Format o)`n")
        $script:VerifyLock.Write($lockBytes, 0, $lockBytes.Length)
        $script:VerifyLock.Flush()
    } catch {
        Set-StageState $Result "FAIL" ("the verify lane lock is held: {0}" -f $lockPath)
        return
    }

    try {
        $verifyDir = $script:VerifyDir
        if (Test-Path -LiteralPath $verifyDir) {
            try { Remove-Item -LiteralPath $verifyDir -Recurse -Force -ErrorAction Stop } catch {
                Set-StageState $Result "FAIL" ("cannot clear the fresh verify dir: {0}" -f $_.Exception.Message)
                return
            }
        }
        New-Item -ItemType Directory -Path $verifyDir -Force | Out-Null
        $envText = @{ QT_ASSUME_STDERR_HAS_CONSOLE = "1" }

        $base = Join-Path $script:LogsDir "verify"
        $res = Invoke-CommandLogged -FilePath $exe -Arguments @("--verify", "--verify-dir", $verifyDir) `
            -LogBase $base -TimeoutSeconds 2400 -Environment $envText -StageLog $Result.log
        $text = $res.Combined
        $summary = Get-LastMatch $text '\[verify\] summary: kind=([^|]+) \| smoke=([^|]+) \| range=([^|]+) \| ticks=(\d+) \| failures=(\d+) \| seconds=([0-9.]+) \| RESULT=(\w+)'
        $assertions = ([regex]::Matches($text, '\[verify\] assert:')).Count
        $a11yLine = Get-LastMatch $text '\[verify\] a11y focus chain:[^\r\n]*'
        $a11yStops = $null
        $a11yUnnamed = $null
        if ($a11yLine) {
            $m = [regex]::Match($a11yLine.Value, 'stops:\s*(\d+)\s*\|\s*unnamed:\s*(\d+)')
            if ($m.Success) {
                $a11yStops = [int]$m.Groups[1].Value
                $a11yUnnamed = [int]$m.Groups[2].Value
            }
        }
        $contrastPairs = $null
        $contrastBelow = $null
        $contrast = Get-LastMatch $text '\[verify\] a11y contrast pairs:\s*(\d+)\s*\|\s*below 4\.5:\s*(\d+)'
        if ($contrast) {
            $contrastPairs = [int]$contrast.Groups[1].Value
            $contrastBelow = [int]$contrast.Groups[2].Value
        }
        $verifyDone = ([regex]::Matches($text, '\[verify\] verify done')).Count
        $screenshots = 0
        if (Test-Path -LiteralPath $verifyDir) {
            $screenshots = @(Get-ChildItem -LiteralPath $verifyDir -Recurse -File -Filter *.png -ErrorAction SilentlyContinue).Count
        }

        $result = $null
        $failures = $null
        $ticks = $null
        $seconds = $null
        if ($summary) {
            $ticks = [int]$summary.Groups[4].Value
            $failures = [int]$summary.Groups[5].Value
            $seconds = [double]$summary.Groups[6].Value
            $result = $summary.Groups[7].Value
        }
        $fullOk = ($res.ExitCode -eq 0 -and $failures -eq 0 -and $result -eq "PASS" -and
            $verifyDone -ge 1 -and $screenshots -ge 10)

        $restore = [ordered]@{ state = "SKIPPED"; status = $null; open = $false }
        if ($fullOk) {
            $restoreBase = Join-Path $script:LogsDir "verify-restore"
            $restoreRes = Invoke-CommandLogged -FilePath $exe -Arguments @("--verify-restore", "--verify-dir", $verifyDir) `
                -LogBase $restoreBase -TimeoutSeconds 600 -Environment $envText -StageLog $Result.log
            $restoreText = $restoreRes.Combined
            $statusMatch = Get-FirstMatch $restoreText '\[verify-restore\] status:\s*(.+)$'
            $restore.status = if ($statusMatch) { $statusMatch.Groups[1].Value.Trim() } else { $null }
            $restore.open = [bool](Get-FirstMatch $restoreText '\[verify-restore\] open:')
            if ($restoreRes.ExitCode -eq 0 -and $restore.status -eq "restored layout" -and $restore.open) {
                $restore.state = "PASS"
            } else {
                $restore.state = "FAIL"
            }
        }

        $Result.measured.exe = $exe
        $Result.measured.exeSha256 = Get-Sha256 $exe
        $Result.measured.environment = "QT_ASSUME_STDERR_HAS_CONSOLE=1"
        $Result.measured.ticks = $ticks
        $Result.measured.failures = $failures
        $Result.measured.seconds = $seconds
        $Result.measured.result = $result
        $Result.measured.assertions = $assertions
        $Result.measured.verifyDone = $verifyDone
        $Result.measured.screenshots = $screenshots
        $Result.measured.a11yLine = if ($a11yLine) { $a11yLine.Value } else { $null }
        $Result.measured.a11yStops = $a11yStops
        $Result.measured.a11yUnnamed = $a11yUnnamed
        $Result.measured.a11yContrastPairs = $contrastPairs
        $Result.measured.a11yContrastBelow = $contrastBelow
        $Result.measured.restore = $restore
        $Result.measured.exitCode = $res.ExitCode
        $Result.measured.timedOut = $res.TimedOut

        if (-not $fullOk) {
            if ($res.TimedOut) {
                Set-StageState $Result "FAIL" "the full --verify timed out"
            } elseif ($res.ExitCode -ne 0) {
                Set-StageState $Result "FAIL" ("--verify exited {0}" -f $res.ExitCode)
            } elseif ($failures -ne 0) {
                Set-StageState $Result "FAIL" ("{0} verify failure(s)" -f $failures)
            } elseif ($result -ne "PASS") {
                Set-StageState $Result "FAIL" "RESULT was not PASS"
            } elseif ($verifyDone -lt 1) {
                Set-StageState $Result "FAIL" "the log has no [verify] verify done"
            } elseif ($screenshots -lt 10) {
                Set-StageState $Result "FAIL" ("only {0} screenshot(s) written" -f $screenshots)
            } else {
                Set-StageState $Result "FAIL" "the verify log did not parse"
            }
        } elseif ($a11yUnnamed -gt 0 -or ($null -ne $contrastBelow -and $contrastBelow -gt 0)) {
            Set-StageState $Result "FAIL" ("a11y: {0} unnamed stop(s), {1} contrast failure(s)" -f $a11yUnnamed, $contrastBelow)
        } elseif ($null -eq $a11yStops -or $a11yStops -le 0) {
            Set-StageState $Result "PARTIAL" "full --verify passed, but the a11y focus-chain line is missing or empty"
        } elseif ($null -eq $contrastPairs) {
            Set-StageState $Result "PARTIAL" "full --verify passed, but the a11y contrast line is missing"
        } elseif ($restore.state -ne "PASS") {
            Set-StageState $Result "PARTIAL" "full --verify passed, but --verify-restore did not record a restored layout"
        } else {
            Set-StageState $Result "PASS" ("{0} ticks, 0 failures, {1} s, {2} screenshots, a11y {3} stops / {4} unnamed" -f
                $ticks, $seconds, $screenshots, $a11yStops, $a11yUnnamed)
        }
        [void](Add-StageArtifact $Result "verify-log" (Join-Path $script:LogsDir "verify.out.log"))
        [void](Add-StageArtifact $Result "verify-stderr" (Join-Path $script:LogsDir "verify.err.log"))
    } finally {
        if ($script:VerifyLock) {
            try { $script:VerifyLock.Dispose() } catch { }
            $script:VerifyLock = $null
        }
    }
}

function Invoke-SoakAppStage($Result) {
    $exe = $script:VerifyExePath
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        Set-StageState $Result "SKIPPED" "verify/soak exe not found: $exe"
        return
    }
    $soakScript = Join-Path $PSScriptRoot "soak-app.ps1"
    if (-not (Test-Path -LiteralPath $soakScript -PathType Leaf)) {
        Set-StageState $Result "FAIL" "tools/soak-app.ps1 is missing"
        return
    }
    $minutes = Get-StageMinutes
    if (Test-Path -LiteralPath $script:SoakDir) {
        try { Remove-Item -LiteralPath $script:SoakDir -Recurse -Force -ErrorAction Stop } catch { }
    }
    New-Item -ItemType Directory -Path $script:SoakDir -Force | Out-Null
    $args = @("-NoProfile", "-File", $soakScript, "-Minutes", "$minutes",
        "-OutDir", $script:SoakDir, "-Exe", $exe, "-Keep")
    $res = Invoke-CommandLogged -FilePath $Pwsh -Arguments $args -LogBase (Join-Path $script:LogsDir "soak-app") `
        -TimeoutSeconds 7200 -StageLog $Result.log
    $soakJson = Join-Path $script:SoakDir "soak.json"
    $doc = $null
    if (Test-Path -LiteralPath $soakJson) {
        try { $doc = Get-Content -LiteralPath $soakJson -Raw | ConvertFrom-Json -ErrorAction Stop } catch { }
    }
    $verdict = if ($doc) { [string]$doc.verdict } else { $null }
    $gateCounts = [ordered]@{ pass = 0; fail = 0; unmeasured = 0; na = 0 }
    $failingGates = @()
    if ($doc -and $doc.gates) {
        foreach ($gate in @($doc.gates)) {
            switch ([string]$gate.status) {
                "PASS" { $gateCounts.pass++ }
                "FAIL" { $gateCounts.fail++; $failingGates += [string]$gate.name }
                "UNMEASURED" { $gateCounts.unmeasured++ }
                default { $gateCounts.na++ }
            }
        }
    }
    $compare = $null
    if ($script:BaselinePath) {
        $compareScript = Join-Path $PSScriptRoot "soak-compare.ps1"
        if (Test-Path -LiteralPath $compareScript -PathType Leaf) {
            $compareJson = Join-Path $script:SoakDir "compare.json"
            $compareMd = Join-Path $script:SoakDir "compare.md"
            $cmp = Invoke-CommandLogged -FilePath $Pwsh -Arguments @("-NoProfile", "-File", $compareScript,
                "-Baseline", $script:BaselinePath, "-Path", $soakJson,
                "-OutJson", $compareJson, "-Markdown", $compareMd, "-Quiet") `
                -LogBase (Join-Path $script:LogsDir "soak-compare") -TimeoutSeconds 300 -StageLog $Result.log
            $compareDoc = $null
            if (Test-Path -LiteralPath $compareJson) {
                try { $compareDoc = Get-Content -LiteralPath $compareJson -Raw | ConvertFrom-Json -ErrorAction Stop } catch { }
            }
            $compare = [ordered]@{
                exitCode = $cmp.ExitCode
                verdict = if ($compareDoc) { [string]$compareDoc.overall } else { $null }
                path = if (Test-Path -LiteralPath $compareJson) { $compareJson } else { $null }
            }
        } else {
            Add-StageNote $Result "soak-compare.ps1 is missing; baseline comparison skipped"
        }
    }

    $Result.measured.minutes = $minutes
    $Result.measured.verdict = $verdict
    $Result.measured.gates = $gateCounts
    $Result.measured.failingGates = $failingGates
    $Result.measured.exitCode = $res.ExitCode
    $Result.measured.compare = $compare
    if ($doc -and $doc.numbers) {
        $Result.measured.workingSetGrowthPct = $doc.numbers.workingSetGrowthPct
        $Result.measured.threadGrowth = $doc.numbers.threadGrowth
        $Result.measured.handleGrowth = $doc.numbers.handleGrowth
        $Result.measured.maxCycleGapSec = $doc.numbers.maxCycleGapSec
        $Result.measured.recordingFiles = $doc.numbers.recordingFiles
    }
    [void](Add-StageArtifact $Result "soak-json" $soakJson)
    [void](Add-StageArtifact $Result "soak-markdown" (Join-Path $script:SoakDir "soak.md"))
    if ($compare -and $compare.path) { [void](Add-StageArtifact $Result "soak-compare" $compare.path) }

    if ($res.ExitCode -ne 0 -or -not $doc -or $verdict -ne "PASS") {
        Set-StageState $Result "FAIL" ("soak-app exit {0}; verdict {1}" -f $res.ExitCode, $verdict)
    } elseif ($compare -and $compare.verdict -eq "REGRESSED") {
        Set-StageState $Result "FAIL" "soak gates PASS but the baseline comparison REGRESSED"
    } elseif ($compare -and $compare.verdict -in @("WORSE", "UNMEASURED")) {
        Set-StageState $Result "PARTIAL" ("soak gates PASS but compare is {0}" -f $compare.verdict)
    } else {
        Set-StageState $Result "PASS" ("soak PASS; {0} pass / {1} fail / {2} unmeasured gates" -f
            $gateCounts.pass, $gateCounts.fail, $gateCounts.unmeasured)
    }
}

function Invoke-SoakLinkStage($Result) {
    $linkExe = Join-Path $RepoRoot "target\release\examples\link_soak.exe"
    if (-not (Test-Path -LiteralPath $linkExe -PathType Leaf)) {
        Set-StageState $Result "SKIPPED" "release Link build absent (cargo build --release -p ferrous-link --example link_soak)"
        return
    }
    $tool = Join-Path $PSScriptRoot "link-idle-check.ps1"
    if (-not (Test-Path -LiteralPath $tool -PathType Leaf)) {
        Set-StageState $Result "FAIL" "tools/link-idle-check.ps1 is missing"
        return
    }
    $modes = @("overload", "idle")
    $modeResults = [ordered]@{}
    $allOk = $true
    foreach ($linkMode in $modes) {
        $modeOut = Join-Path $script:LinkDir $linkMode
        if (Test-Path -LiteralPath $modeOut) {
            try { Remove-Item -LiteralPath $modeOut -Recurse -Force -ErrorAction Stop } catch { }
        }
        New-Item -ItemType Directory -Path $modeOut -Force | Out-Null
        $res = Invoke-CommandLogged -FilePath $Pwsh -Arguments @("-NoProfile", "-File", $tool,
            "-Mode", $linkMode, "-OutDir", $modeOut, "-Exe", $linkExe, "-Keep") `
            -LogBase (Join-Path $script:LogsDir "link-$linkMode") -TimeoutSeconds 1200 -StageLog $Result.log
        $jsonPath = Join-Path $modeOut "$linkMode.json"
        $doc = $null
        if (Test-Path -LiteralPath $jsonPath) {
            try { $doc = Get-Content -LiteralPath $jsonPath -Raw | ConvertFrom-Json -ErrorAction Stop } catch { }
        }
        $verdict = if ($doc) { [string]$doc.verdict } else { $null }
        $modeResults[$linkMode] = [ordered]@{
            exitCode = $res.ExitCode
            verdict = $verdict
            json = $jsonPath
        }
        if ($res.ExitCode -ne 0 -or $verdict -ne "PASS") { $allOk = $false }
        [void](Add-StageArtifact $Result ("link-" + $linkMode) $jsonPath)
    }
    $Result.measured.modes = $modeResults
    $Result.measured.overload = $modeResults["overload"]
    $Result.measured.idle = $modeResults["idle"]
    if ($allOk) {
        Set-StageState $Result "PASS" "overload and idle both PASS"
    } else {
        Set-StageState $Result "FAIL" "one or both Link modes failed"
    }
}

function Find-StagedPayload([string]$PackageOut) {
    if (-not (Test-Path -LiteralPath $PackageOut)) { return $null }
    foreach ($dir in @(Get-ChildItem -LiteralPath $PackageOut -Directory -ErrorAction SilentlyContinue)) {
        if (Test-Path -LiteralPath (Join-Path $dir.FullName "ferrous_qt.exe")) { return $dir.FullName }
    }
    return $null
}

function Invoke-PackageStage($Result) {
    $packageScript = Join-Path $PSScriptRoot "package-qt.ps1"
    if (-not (Test-Path -LiteralPath $packageScript -PathType Leaf)) {
        Set-StageState $Result "FAIL" "tools/package-qt.ps1 is missing"
        return
    }
    if (Test-Path -LiteralPath $script:PackageOutputPath) {
        $underBundle = $script:PackageOutputPath.StartsWith($script:OutDir + [System.IO.Path]::DirectorySeparatorChar,
            [System.StringComparison]::OrdinalIgnoreCase)
        if ($underBundle) {
            try { Remove-Item -LiteralPath $script:PackageOutputPath -Recurse -Force -ErrorAction Stop } catch {
                Set-StageState $Result "FAIL" ("cannot clear the package output: {0}" -f $_.Exception.Message)
                return
            }
        } elseif (@(Get-ChildItem -LiteralPath $script:PackageOutputPath -Force -ErrorAction SilentlyContinue).Count -gt 0) {
            Set-StageState $Result "FAIL" "package output is not empty and is outside the bundle; choose a new/empty folder"
            return
        }
    }
    New-Item -ItemType Directory -Path $script:PackageOutputPath -Force | Out-Null
    $args = @("-NoProfile", "-File", $packageScript, "-OutputDir", $script:PackageOutputPath)
    if ($Sign) {
        $args += "-Sign"
        if ($SignThumbprint) { $args += @("-SignThumbprint", $SignThumbprint) }
        if ($TimestampUrl) { $args += @("-TimestampUrl", $TimestampUrl) }
        if ($SignAllowUntrusted) { $args += "-SignAllowUntrusted" }
    }
    $res = Invoke-CommandLogged -FilePath $Pwsh -Arguments $args -LogBase (Join-Path $script:LogsDir "package") `
        -TimeoutSeconds 3600 -StageLog $Result.log
    $staged = Find-StagedPayload $script:PackageOutputPath
    $exe = if ($staged) { Join-Path $staged "ferrous_qt.exe" } else { $null }
    $zip = @(Get-ChildItem -LiteralPath $script:PackageOutputPath -File -Filter "*-win64.zip" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1)
    $zipPath = if ($zip.Count -gt 0) { $zip[0].FullName } else { $null }
    $launchSummary = Join-Path $script:PackageOutputPath "verify\launch-summary.txt"
    $launchText = if (Test-Path -LiteralPath $launchSummary) { Get-Content -LiteralPath $launchSummary -Raw } else { "" }
    $launchAlive = $launchText -match 'result=alive'
    $payloadSignature = Get-SignatureInfo $exe
    $Result.measured.exitCode = $res.ExitCode
    $Result.measured.timedOut = $res.TimedOut
    $Result.measured.packageDir = $script:PackageOutputPath
    $Result.measured.stagedDir = $staged
    $Result.measured.zip = if ($zipPath) { (Get-FileArtifact "package-zip" $zipPath) } else { $null }
    $Result.measured.exe = if ($exe -and (Test-Path -LiteralPath $exe)) { (Get-FileArtifact "staged-exe" $exe) } else { $null }
    $Result.measured.launchSummary = if (Test-Path -LiteralPath $launchSummary) { $launchSummary } else { $null }
    $Result.measured.launchAlive = $launchAlive
    $Result.measured.payloadSignature = $payloadSignature
    if ($zipPath) { [void](Add-StageArtifact $Result "package-zip" $zipPath) }
    if ($exe -and (Test-Path -LiteralPath $exe)) { [void](Add-StageArtifact $Result "staged-exe" $exe) }
    if ($launchSummary -and (Test-Path -LiteralPath $launchSummary)) { [void](Add-StageArtifact $Result "launch-summary" $launchSummary) }

    if ($res.ExitCode -eq 0 -and $zipPath -and $exe -and (Test-Path -LiteralPath $exe) -and $launchAlive) {
        Set-StageState $Result "PASS" ("zip + staged exe + launch summary alive; {0}" -f (Split-Path -Leaf $zipPath))
    } else {
        $why = if ($res.ExitCode -ne 0) { "package-qt exited $($res.ExitCode)" }
            elseif (-not $zipPath) { "no *-win64.zip" }
            elseif (-not $exe -or -not (Test-Path -LiteralPath $exe)) { "no staged ferrous_qt.exe" }
            elseif (-not $launchAlive) { "launch summary is missing/not alive" }
            else { "package evidence incomplete" }
        Set-StageState $Result "FAIL" $why
    }
}

function Invoke-InstallerStage($Result) {
    $staged = Find-StagedPayload $script:PackageOutputPath
    if (-not $staged) {
        Set-StageState $Result "SKIPPED" "no staged payload; package stage must produce FerrousStudio-Qt\ferrous_qt.exe"
        return
    }
    $iscc = Get-InnoCompiler
    $Result.measured.iscc = $iscc
    if (-not $iscc) {
        Set-StageState $Result "PARTIAL" "Inno Setup 6.6+ not found (PATH or Program Files); Setup OWED"
        return
    }
    $version = Get-CargoVersion
    $iss = Join-Path $RepoRoot "installer\FerrousQt.iss"
    if (-not (Test-Path -LiteralPath $iss -PathType Leaf)) {
        Set-StageState $Result "FAIL" "installer\FerrousQt.iss is missing"
        return
    }
    $args = @("/Q", "/O$($script:PackageOutputPath)", "/DAppVersion=$version",
        "/DQtPayload=$staged", $iss)
    $res = Invoke-CommandLogged -FilePath $iscc -Arguments $args -LogBase (Join-Path $script:LogsDir "installer") `
        -TimeoutSeconds 900 -StageLog $Result.log
    $setup = @(Get-ChildItem -LiteralPath $script:PackageOutputPath -File -Filter "*-Setup.exe" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1)
    $setupPath = if ($setup.Count -gt 0) { $setup[0].FullName } else { $null }
    $signature = Get-SignatureInfo $setupPath
    $Result.measured.version = $version
    $Result.measured.setup = if ($setupPath) { (Get-FileArtifact "setup" $setupPath) } else { $null }
    $Result.measured.setupSignature = $signature
    $Result.measured.exitCode = $res.ExitCode
    $Result.measured.timedOut = $res.TimedOut
    if ($setupPath) { [void](Add-StageArtifact $Result "setup" $setupPath) }
    if ($res.ExitCode -eq 0 -and $setupPath) {
        Set-StageState $Result "PASS" ("Setup compiled: {0}" -f (Split-Path -Leaf $setupPath))
    } else {
        Set-StageState $Result "FAIL" ("ISCC exited {0}; Setup present: {1}" -f $res.ExitCode, [bool]$setupPath)
    }
}

function Invoke-PayloadAuditStage($Result) {
    $staged = Find-StagedPayload $script:PackageOutputPath
    if (-not $staged) {
        Set-StageState $Result "SKIPPED" "no staged payload; run package first"
        return
    }
    $parity = Join-Path $PSScriptRoot "check-payload-parity.ps1"
    $check = Join-Path $PSScriptRoot "check-payload.ps1"
    if (-not (Test-Path -LiteralPath $parity) -or -not (Test-Path -LiteralPath $check)) {
        Set-StageState $Result "FAIL" "check-payload-parity.ps1 or check-payload.ps1 is missing"
        return
    }
    $parityRes = Invoke-CommandLogged -FilePath $Pwsh -Arguments @("-NoProfile", "-File", $parity) `
        -LogBase (Join-Path $script:LogsDir "payload-parity") -TimeoutSeconds 600 -StageLog $Result.log
    $checkRes = Invoke-CommandLogged -FilePath $Pwsh -Arguments @("-NoProfile", "-File", $check,
        "-PayloadDir", $staged, "-RepoRoot", $RepoRoot,
        "-ManifestPath", (Join-Path $RepoRoot "installer\payload.manifest.json")) `
        -LogBase (Join-Path $script:LogsDir "payload-check") -TimeoutSeconds 600 -StageLog $Result.log
    $parityText = $parityRes.Combined
    $checkText = $checkRes.Combined
    $manifestMatch = Get-FirstMatch $parityText 'manifest\s*:\s*(\d+)\s+files,\s*(\d+)\s+FFI DLLs,\s*(\d+)\s+licences'
    $filesMatch = Get-FirstMatch $checkText 'files\s*:\s*(\d+)\s+\(([0-9.]+)\s+MB\)'
    $dllMatch = Get-FirstMatch $checkText 'DLLs\s*:\s*(\d+)'
    $licenceMatch = Get-FirstMatch $checkText 'licences:\s*(\d+)\s+declared'
    $Result.measured.parityExitCode = $parityRes.ExitCode
    $Result.measured.checkExitCode = $checkRes.ExitCode
    $Result.measured.manifestFiles = if ($manifestMatch) { [int]$manifestMatch.Groups[1].Value } else { $null }
    $Result.measured.ffiDlls = if ($manifestMatch) { [int]$manifestMatch.Groups[2].Value } else { $null }
    $Result.measured.manifestLicences = if ($manifestMatch) { [int]$manifestMatch.Groups[3].Value } else { $null }
    $Result.measured.payloadFiles = if ($filesMatch) { [int]$filesMatch.Groups[1].Value } else { $null }
    $Result.measured.payloadMb = if ($filesMatch) { [double]$filesMatch.Groups[2].Value } else { $null }
    $Result.measured.payloadDlls = if ($dllMatch) { [int]$dllMatch.Groups[1].Value } else { $null }
    $Result.measured.payloadLicences = if ($licenceMatch) { [int]$licenceMatch.Groups[1].Value } else { $null }
    if ($parityRes.ExitCode -eq 0 -and $checkRes.ExitCode -eq 0) {
        Set-StageState $Result "PASS" ("{0} files / {1} FFI DLLs / {2} licences; parity + audit pass" -f
            $Result.measured.payloadFiles, $Result.measured.ffiDlls, $Result.measured.manifestLicences)
    } else {
        Set-StageState $Result "FAIL" ("parity exit {0}, payload check exit {1}" -f $parityRes.ExitCode, $checkRes.ExitCode)
    }
}

function Invoke-SelfTestStage($Result, [int]$ExitCode) {
    $command = "Write-Output selftest-$($Result.name); exit $ExitCode"
    $res = Invoke-CommandLogged -FilePath $Pwsh -Arguments @("-NoProfile", "-Command", $command) `
        -LogBase (Join-Path $script:LogsDir $Result.name) -TimeoutSeconds 60 -StageLog $Result.log
    $Result.measured.exitCode = $res.ExitCode
    $Result.measured.command = $res.Command
    if ($res.ExitCode -eq 0 -and $ExitCode -eq 0) {
        Set-StageState $Result "PASS" "fake stage exited 0"
    } else {
        Set-StageState $Result "FAIL" ("fake stage exited {0} (wanted {1})" -f $res.ExitCode, $ExitCode)
    }
}

function Invoke-Stage([string]$Name) {
    $result = New-StageResult $Name
    $result.startedAt = (Get-Date).ToString("o")
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        Set-Content -LiteralPath $result.log -Value ("# acceptance stage: {0}`nstarted: {1}`nrepo: {2}`ncommand: {3}`n`n" -f
            $Name, $result.startedAt, $RepoRoot, $result.command) -Encoding utf8
        switch ($Name) {
            "tests" { Invoke-TestsStage $result }
            "pipeline-budget" { Invoke-PipelineBudgetStage $result }
            "verify" { Invoke-VerifyStage $result }
            "soak-app" { Invoke-SoakAppStage $result }
            "soak-link" { Invoke-SoakLinkStage $result }
            "package" { Invoke-PackageStage $result }
            "installer" { Invoke-InstallerStage $result }
            "payload-audit" { Invoke-PayloadAuditStage $result }
            "selftest-pass" { Invoke-SelfTestStage $result 0 }
            "selftest-fail" { Invoke-SelfTestStage $result 1 }
            default { Set-StageState $result "FAIL" "unknown stage $Name" }
        }
    } catch {
        Set-StageState $result "FAIL" ("stage exception: {0}" -f $_.Exception.Message)
    } finally {
        $timer.Stop()
        $result.endedAt = (Get-Date).ToString("o")
        $result.durationSeconds = [Math]::Round($timer.Elapsed.TotalSeconds, 1)
        Add-LogText $result.log ("`nstate={0}`nreason={1}`nduration={2}s`n" -f
            $result.state, $result.reason, $result.durationSeconds)
    }
    return $result
}

# --- Report ----------------------------------------------------------------

function Get-Result([string]$Name) {
    $found = @($script:Results | Where-Object { $_.name -eq $Name })
    if ($found.Count -eq 0) { return $null }
    return $found[0]
}

function Get-ShortHash($Artifact) {
    if ($Artifact -and $Artifact.sha256 -and ([string]$Artifact.sha256).Length -ge 12) {
        return ([string]$Artifact.sha256).Substring(0, 12)
    }
    return "n/a"
}

function Get-StageKeyText($Result) {
    if ($null -eq $Result) { return "not run" }
    if ($Result.state -eq "SKIPPED") { return $Result.reason }
    switch ($Result.name) {
        "tests" {
            if (-not (Test-Field $Result.measured "passed")) { return $Result.reason }
            return ("{0} passed / {1} failed; {2} command(s)" -f
                $Result.measured.passed, $Result.measured.failed, @($Result.measured.commands).Count)
        }
        "pipeline-budget" {
            if (-not (Test-Field $Result.measured "passLine")) { return $Result.reason }
            return ("{0} scenes; {1}" -f $Result.measured.scenes, $Result.measured.passLine)
        }
        "verify" {
            if (-not (Test-Field $Result.measured "ticks")) { return $Result.reason }
            return ("{0} ticks / {1} failures / {2} s; a11y {3}/{4}; {5} screenshots; restore {6}" -f
                $Result.measured.ticks, $Result.measured.failures, $Result.measured.seconds,
                $Result.measured.a11yStops, $Result.measured.a11yUnnamed, $Result.measured.screenshots,
                $(if (Test-Field $Result.measured "restore") { $Result.measured.restore.state } else { "not run" }))
        }
        "soak-app" {
            if (-not (Test-Field $Result.measured "verdict")) { return $Result.reason }
            $compareText = if ($Result.measured.compare) { $Result.measured.compare.verdict } else { "off" }
            return ("verdict {0}; {1} pass / {2} fail gates; compare {3}" -f
                $Result.measured.verdict, $Result.measured.gates.pass, $Result.measured.gates.fail, $compareText)
        }
        "soak-link" {
            if (-not (Test-Field $Result.measured "overload")) { return $Result.reason }
            return ("overload {0} / idle {1}" -f
                $Result.measured.overload.verdict, $Result.measured.idle.verdict)
        }
        "package" {
            if (-not (Test-Field $Result.measured "zip")) { return $Result.reason }
            $zip = if ($Result.measured.zip) { Get-ShortHash $Result.measured.zip } else { "no zip" }
            $exe = if ($Result.measured.exe) { Get-ShortHash $Result.measured.exe } else { "no exe" }
            return ("zip {0}; exe {1}; launch alive {2}" -f $zip, $exe, $Result.measured.launchAlive)
        }
        "installer" {
            if ((Test-Field $Result.measured "setup") -and $Result.measured.setup) {
                return ("Setup {0} ({1} bytes); signed {2}" -f
                    (Split-Path -Leaf $Result.measured.setup.path), $Result.measured.setup.bytes,
                    (Test-Signed $Result.measured.setupSignature))
            }
            return $Result.reason
        }
        "payload-audit" {
            if (-not (Test-Field $Result.measured "payloadFiles")) { return $Result.reason }
            return ("{0} files / {1} DLLs / {2} licences" -f
                $Result.measured.payloadFiles, $Result.measured.payloadDlls, $Result.measured.payloadLicences)
        }
        default { return $Result.reason }
    }
}

function Get-GateState([string]$Name) {
    $result = Get-Result $Name
    if ($null -eq $result) { return "NOT PROVEN" }
    return $result.state
}

function Get-SignedGate {
    $package = Get-Result "package"
    $installer = Get-Result "installer"
    $payloadSig = if ($package -and (Test-Field $package.measured "payloadSignature")) { $package.measured.payloadSignature } else { $null }
    $setupSig = if ($installer -and (Test-Field $installer.measured "setupSignature")) { $installer.measured.setupSignature } else { $null }
    $payloadSigned = Test-Signed $payloadSig
    $setupSigned = Test-Signed $setupSig
    $state = if ($payloadSigned -and $setupSigned) { "SIGNED" }
        elseif ($payloadSigned) { "PARTIAL" }
        elseif ($script:SignRequested) { "PARTIAL" }
        else { "UNSIGNED" }
    return [ordered]@{
        state   = $state
        payload = $payloadSig
        setup   = $setupSig
        policy  = "Self-signed Authenticode (owner decision 2026-12-07); tamper evidence, not SmartScreen reputation. Sign the Setup after ISCC with tools/ferrous-sign.ps1 Sign -SetupOnly."
    }
}

function Get-NotProven {
    $items = [System.Collections.Generic.List[object]]::new()
    $seen = @{}
    function Add-Item([string]$Item, [string]$State, [string]$Reason) {
        $key = "$Item|$State"
        if ($seen.ContainsKey($key)) { return }
        $seen[$key] = $true
        $items.Add([ordered]@{ item = $Item; state = $State; reason = $Reason })
    }
    if ($SelfTest) {
        Add-Item "release evidence" "NOT RUN" "self-test only; no real stage ran"
        return @($items)
    }
    if ($script:Dirty) {
        Add-Item "clean frozen tree" "DIRTY" $(if ($script:DirtyRecorded) {
                "the tree was dirty; dirty.diff is recorded, but this bundle is not release evidence"
            } else {
                "the tree was dirty and the diff was not recorded in this run (self-test)"
            })
    }
    Add-Item "two-machine Link/network evidence" "OWED" "needs a second PC/NIC; the loopback does not prove DNS/NAT/firewall/latency"
    Add-Item "clean Windows VM / Windows Sandbox install, uninstall, coexistence" "OWED" "no clean machine was used; this bundle does not prove the installer on a fresh OS"
    Add-Item "live RTMP service ingest with a real stream key" "OWED" "loopback listener only; service auth/TLS/CDN are not proven"
    Add-Item "NVDA/Narrator, Windows high contrast, 4K at 100 %, mixed DPI" "OWED" "automated a11y only; the owner checklist is manual"
    Add-Item "hardware matrix / validation day" "OWED" "docs/VALIDATION.md blocks 1-8 and the hardware matrix are not run here"

    $verifyResult = Get-Result "verify"
    $staged = Find-StagedPayload $script:PackageOutputPath
    $verifyIsPackaged = $false
    if ($verifyResult -and $verifyResult.measured.exe) {
        $verifyPath = [string]$verifyResult.measured.exe
        $verifyIsPackaged = $verifyPath -like "*\FerrousStudio-Qt\ferrous_qt.exe"
        if (-not $verifyIsPackaged -and $staged) {
            $verifyIsPackaged = $verifyPath.StartsWith($staged,
                [System.StringComparison]::OrdinalIgnoreCase)
        }
    }
    if (-not $verifyIsPackaged) {
        $verified = if ($verifyResult -and (Test-Field $verifyResult.measured "exe")) { $verifyResult.measured.exe } else { $script:VerifyExePath }
        Add-Item "packaged-payload full --verify" "OWED" ("this run verified '{0}'; re-run -Stage verify with -VerifyExe on the staged payload" -f $verified)
    }
    $signed = Get-SignedGate
    if ($signed.state -ne "SIGNED") {
        Add-Item "signed payload and Setup" $signed.state ("payload signed={0}; Setup signed={1}; {2}" -f
            (Test-Signed $signed.payload), (Test-Signed $signed.setup), $signed.policy)
    }
    foreach ($result in $script:Results) {
        if ($result.state -in @("SKIPPED", "PARTIAL")) {
            Add-Item ("stage " + $result.name) $result.state $result.reason
        }
    }
    if (-not $SelfTest) {
        foreach ($name in $script:StageOrder) {
            if ($null -eq (Get-Result $name)) {
                Add-Item ("stage " + $name) "NOT IN SCOPE" "not selected by this mode/range"
            }
        }
    }
    if (-not (Get-Result "installer") -or (Get-Result "installer").state -ne "PASS") {
        Add-Item "installer clean install/uninstall" "OWED" "requires the clean-VM item above"
    }
    return @($items)
}

function Get-OverallVerdict {
    $states = @($script:Results | ForEach-Object { $_.state })
    if ($SelfTest) {
        if ($states -contains "FAIL") { return "FAIL" }
        return "PASS"
    }
    if ($states -contains "FAIL") { return "FAIL" }
    if ($states -contains "PARTIAL" -or $states -contains "SKIPPED") { return "PARTIAL" }
    return "PASS"
}

function Write-Reports([string]$Verdict, [int]$ExitCode) {
    $results = @($script:Results | Sort-Object { $_.index })
    $gates = [ordered]@{
        tests = [ordered]@{
            state = Get-GateState "tests"
            measured = (Get-Result "tests").measured
        }
        pipelineBudget = [ordered]@{
            state = Get-GateState "pipeline-budget"
            measured = (Get-Result "pipeline-budget").measured
        }
        fullVerify = [ordered]@{
            state = Get-GateState "verify"
            failures = if (Get-Result "verify") { (Get-Result "verify").measured.failures } else { $null }
            measured = (Get-Result "verify").measured
        }
        soakApp = [ordered]@{
            state = Get-GateState "soak-app"
            measured = (Get-Result "soak-app").measured
        }
        soakLink = [ordered]@{
            state = Get-GateState "soak-link"
            measured = (Get-Result "soak-link").measured
        }
        package = [ordered]@{
            state = Get-GateState "package"
            measured = (Get-Result "package").measured
        }
        installer = [ordered]@{
            state = Get-GateState "installer"
            measured = (Get-Result "installer").measured
        }
        payloadAudit = [ordered]@{
            state = Get-GateState "payload-audit"
            measured = (Get-Result "payload-audit").measured
        }
        signed = Get-SignedGate
        twoMachine = [ordered]@{
            state = "OWED"
            reason = "needs a second PC/NIC; never PASS in this harness"
        }
        cleanVm = [ordered]@{
            state = "OWED"
            reason = "needs a clean Windows VM/Sandbox; never PASS in this harness"
        }
    }
    $notProven = Get-NotProven
    $artifacts = [System.Collections.Generic.List[object]]::new()
    $artifactSeen = @{}
    foreach ($result in $results) {
        foreach ($artifact in @($result.artifacts)) {
            if ($null -eq $artifact) { continue }
            $key = [string]$artifact.path
            if ($artifactSeen.ContainsKey($key)) { continue }
            $artifactSeen[$key] = $true
            $artifacts.Add($artifact)
        }
    }
    $dirtyDoc = [ordered]@{
        dirty = $script:Dirty
        allowed = [bool]$AllowDirty
        recorded = $script:DirtyRecorded
        files = $script:DirtyLines.Count
        status = $script:DirtyLines
        statusPath = if ($script:DirtyRecorded) { $script:DirtyStatusPath } else { $null }
        statusSha256 = $script:DirtyStatusSha
        diffPath = if ($script:DirtyRecorded) { $script:DirtyDiffPath } else { $null }
        diffSha256 = $script:DirtyDiffSha
        diffBytes = $script:DirtyDiffBytes
    }
    $doc = [ordered]@{
        schema = "ferrous.acceptance"
        version = 1
        generatedAt = (Get-Date).ToString("o")
        mode = $(if ($SelfTest) { "SelfTest" } else { $Mode })
        selfTest = $SelfTest
        commit = $script:Commit
        dirty = $dirtyDoc
        outDir = $script:OutDir
        verifyExe = $script:VerifyExePath
        verifyDir = $script:VerifyDir
        packageDir = $script:PackageOutputPath
        baseline = $script:BaselinePath
        machine = [ordered]@{
            computer = $env:COMPUTERNAME
            os = [System.Environment]::OSVersion.VersionString
            pwsh = $PSVersionTable.PSVersion.ToString()
            processors = [Environment]::ProcessorCount
        }
        scope = [ordered]@{
            stages = @($results | ForEach-Object { $_.name })
            resumed = $null -ne $script:PrioredReport
            stage = $Stage
            from = $From
            to = $To
            includeSoak = [bool]$IncludeSoak
            sign = [bool]$Sign
        }
        gates = $gates
        stages = @(foreach ($result in $results) {
                [ordered]@{
                    index = $result.index
                    name = $result.name
                    title = $result.title
                    state = $result.state
                    reason = $result.reason
                    startedAt = $result.startedAt
                    endedAt = $result.endedAt
                    durationSeconds = $result.durationSeconds
                    command = $result.command
                    artifact = $result.artifact
                    passRule = $result.passRule
                    log = $result.log
                    measured = $result.measured
                    artifacts = @($result.artifacts)
                    notes = @($result.notes)
                }
            })
        artifacts = @($artifacts)
        notProven = $notProven
        verdict = $Verdict
        exitCode = $ExitCode
    }
    $jsonPath = Join-Path $script:OutDir "acceptance.json"
    [System.IO.File]::WriteAllText($jsonPath, (($doc | ConvertTo-Json -Depth 20) + "`n"), $Utf8NoBom)

    $md = [System.Text.StringBuilder]::new()
    [void]$md.AppendLine("# Ferrous Studio acceptance - $Verdict")
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("Commit: ``{0}`` ({1})" -f $script:Commit.id, $script:Commit.branch))
    [void]$md.AppendLine(("Dirty: {0}{1}" -f $(if ($script:Dirty) { "yes" } else { "no" }),
        $(if ($script:DirtyRecorded) { " (recorded: dirty.diff; " + $script:DirtyLines.Count + " status entries)" }
          elseif ($script:Dirty) { " (not recorded in this run)" } else { "" })))
    [void]$md.AppendLine(("Mode: {0}; bundle: ``{1}``" -f $doc.mode, $script:OutDir))
    [void]$md.AppendLine(("Scope: {0} stage(s); {1}" -f $results.Count,
        $(if ($SelfTest) { "self-test only" }
          elseif ($Mode -eq "Full" -and $results.Count -eq 8) { "full stage set" }
          else { "subset; not a full release bundle" })))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Stages")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| # | Stage | State | Duration | Key measured | Log |")
    [void]$md.AppendLine("|---|---|---|---|---|---|")
    foreach ($result in $results) {
        $key = (Get-StageKeyText $result) -replace '\|', '\|'
        $logName = Split-Path -Leaf $result.log
        [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} | ``{5}`` |" -f
            $result.index, $result.title, $result.state,
            $(if ($null -ne $result.durationSeconds) { "$($result.durationSeconds) s" } else { "-" }),
            $key, $logName))
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Gates")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Gate | State | Evidence |")
    [void]$md.AppendLine("|---|---|---|")
    [void]$md.AppendLine(("| source gates (tests / clippy / fmt) | {0} | {1} |" -f
        $gates.tests.state, (Get-GateEvidence "tests")))
    [void]$md.AppendLine(("| full --verify (0 failures) | {0} | {1} |" -f
        $gates.fullVerify.state, (Get-GateEvidence "fullVerify")))
    [void]$md.AppendLine(("| pipeline-budget PASS (6 scenes) | {0} | {1} |" -f
        $gates.pipelineBudget.state, (Get-GateEvidence "pipelineBudget")))
    [void]$md.AppendLine(("| soak-app gates | {0} | {1} |" -f
        $gates.soakApp.state, (Get-GateEvidence "soakApp")))
    [void]$md.AppendLine(("| soak-link gates | {0} | {1} |" -f
        $gates.soakLink.state, (Get-GateEvidence "soakLink")))
    [void]$md.AppendLine(("| package (zip + launch) | {0} | {1} |" -f
        $gates.package.state, (Get-GateEvidence "package")))
    [void]$md.AppendLine(("| signed-or-not | {0} | {1} |" -f
        $gates.signed.state, (Get-GateEvidence "signed")))
    [void]$md.AppendLine(("| two-machine Link/network | {0} | {1} |" -f
        $gates.twoMachine.state, $gates.twoMachine.reason))
    [void]$md.AppendLine(("| clean VM / Sandbox install | {0} | {1} |" -f
        $gates.cleanVm.state, $gates.cleanVm.reason))
    [void]$md.AppendLine(("| installer | {0} | {1} |" -f
        $gates.installer.state, (Get-GateEvidence "installer")))
    [void]$md.AppendLine(("| payload audit | {0} | {1} |" -f
        $gates.payloadAudit.state, (Get-GateEvidence "payloadAudit")))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Artifacts")
    [void]$md.AppendLine("")
    if ($artifacts.Count -eq 0) {
        [void]$md.AppendLine("None.")
    } else {
        [void]$md.AppendLine("| Role | File | Bytes | SHA-256 |")
        [void]$md.AppendLine("|---|---|---|---|")
        foreach ($artifact in $artifacts) {
            [void]$md.AppendLine(("| {0} | ``{1}`` | {2} | {3} |" -f
                $artifact.role, (Split-Path -Leaf $artifact.path), $artifact.bytes, $artifact.sha256))
        }
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## What is not proven")
    [void]$md.AppendLine("")
    if ($notProven.Count -eq 0) {
        [void]$md.AppendLine("None.")
    } else {
        foreach ($item in $notProven) {
            [void]$md.AppendLine(("- **{0}** - {1}: {2}" -f $item.item, $item.state, $item.reason))
        }
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Stage detail")
    [void]$md.AppendLine("")
    foreach ($result in $results) {
        [void]$md.AppendLine(("### {0}. {1} - {2}" -f $result.index, $result.title, $result.state))
        [void]$md.AppendLine("")
        [void]$md.AppendLine(("- command: ``{0}``" -f $result.command))
        [void]$md.AppendLine(("- artifact: ``{0}``" -f $result.artifact))
        [void]$md.AppendLine(("- pass rule: {0}" -f $result.passRule))
        [void]$md.AppendLine(("- measured: {0}" -f (Get-StageKeyText $result)))
        foreach ($note in @($result.notes)) { [void]$md.AppendLine(("- note: {0}" -f $note)) }
        [void]$md.AppendLine("")
    }
    [void]$md.AppendLine("## Resume")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("Re-run one stage into this bundle (same commit):")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("``````powershell")
    [void]$md.AppendLine(("pwsh -File tools/acceptance.ps1 -Stage <name> -OutDir {0}" -f $script:OutDir))
    [void]$md.AppendLine("``````")
    $mdPath = Join-Path $script:OutDir "acceptance.md"
    [System.IO.File]::WriteAllText($mdPath, $md.ToString(), $Utf8NoBom)
    return [ordered]@{ Json = $jsonPath; Markdown = $mdPath }
}

function Get-GateEvidence([string]$Name) {
    switch ($Name) {
        "fullVerify" {
            $r = Get-Result "verify"
            if (-not $r) { return "stage not run" }
            if (-not (Test-Field $r.measured "ticks")) { return $r.reason }
            return ("{0} ticks, {1} failures, {2} s, RESULT={3}, a11y {4} stops / {5} unnamed, {6} screenshots, restore {7}" -f
                $r.measured.ticks, $r.measured.failures, $r.measured.seconds, $r.measured.result,
                $r.measured.a11yStops, $r.measured.a11yUnnamed, $r.measured.screenshots, $r.measured.restore.state)
        }
        "pipelineBudget" {
            $r = Get-Result "pipeline-budget"
            if (-not $r) { return "stage not run" }
            if (-not (Test-Field $r.measured "passLine")) { return $r.reason }
            return $r.measured.passLine
        }
        "soakApp" {
            $r = Get-Result "soak-app"
            if (-not $r) { return "stage not run" }
            if (-not (Test-Field $r.measured "verdict")) { return $r.reason }
            $cmp = if ($r.measured.compare) { $r.measured.compare.verdict } else { "off" }
            return ("verdict {0}; gates {1}/{2}/{3}; compare {4}" -f $r.measured.verdict,
                $r.measured.gates.pass, $r.measured.gates.fail, $r.measured.gates.unmeasured, $cmp)
        }
        "soakLink" {
            $r = Get-Result "soak-link"
            if (-not $r) { return "stage not run" }
            if (-not (Test-Field $r.measured "overload")) { return $r.reason }
            return ("overload {0}; idle {1}" -f $r.measured.overload.verdict, $r.measured.idle.verdict)
        }
        "signed" {
            $s = Get-SignedGate
            return ("payload {0}; Setup {1}" -f
                $(if ($s.payload) { $s.payload.status } else { "not built" }),
                $(if ($s.setup) { $s.setup.status } else { "not built" }))
        }
        "installer" {
            $r = Get-Result "installer"
            if (-not $r) { return "stage not run" }
            return $r.reason
        }
        "tests" {
            $r = Get-Result "tests"
            if (-not $r) { return "stage not run" }
            return ("{0} passed / {1} failed" -f $r.measured.passed, $r.measured.failed)
        }
        "package" {
            $r = Get-Result "package"
            if (-not $r) { return "stage not run" }
            if (-not (Test-Field $r.measured "zip")) { return $r.reason }
            return ("zip {0}; exe {1}; launch alive {2}" -f
                $(if ($r.measured.zip) { Get-ShortHash $r.measured.zip } else { "no" }),
                $(if ($r.measured.exe) { Get-ShortHash $r.measured.exe } else { "no" }),
                $r.measured.launchAlive)
        }
        "payloadAudit" {
            $r = Get-Result "payload-audit"
            if (-not $r) { return "stage not run" }
            if (-not (Test-Field $r.measured "parityExitCode")) { return $r.reason }
            return ("parity exit {0}; payload check exit {1}" -f $r.measured.parityExitCode, $r.measured.checkExitCode)
        }
        default { return "" }
    }
}

# --- Main ------------------------------------------------------------------

try {
    if ($Stage -and ($From -or $To)) { throw "-Stage cannot be combined with -From/-To" }
    if ($SelfTest -and $Mode -ne "Full") { throw "-SelfTest uses the Full dirty/lock path only; omit -Mode" }
    if ($Stage -in @("selftest-pass", "selftest-fail") -and -not $SelfTest) { throw "selftest stages require -SelfTest" }

    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    if (-not $OutDir) {
        $OutDir = Join-Path $RepoRoot ("target\acceptance\" + $Mode.ToLowerInvariant() + "-" + $stamp)
        if ($SelfTest) { $OutDir = Join-Path $RepoRoot ("target\acceptance\selftest-" + $stamp) }
    }
    $script:OutDir = Assert-SafeOutputPath $OutDir "the bundle"
    if (-not $PackageOutput) {
        $script:PackageOutputPath = Join-Path $script:OutDir "package"
    } else {
        $script:PackageOutputPath = Assert-SafeOutputPath $PackageOutput "the package output"
    }
    if ($script:PackageOutputPath -eq $script:OutDir -or
        $script:OutDir.StartsWith($script:PackageOutputPath + [System.IO.Path]::DirectorySeparatorChar,
            [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "the package output must not be the bundle folder or one of its parents"
    }
    $script:VerifyDir = Join-Path $script:OutDir "verify"
    $script:LogsDir = Join-Path $script:OutDir "logs"
    $script:SoakDir = Join-Path $script:OutDir "soak"
    $script:LinkDir = Join-Path $script:OutDir "link"
    $script:VerifyExePath = Get-FullPath $VerifyExe
    $script:DirtyStatusPath = Join-Path $script:OutDir "dirty-status.txt"
    $script:DirtyDiffPath = Join-Path $script:OutDir "dirty.diff"
    $script:DirtyStatusSha = $null
    $script:DirtyDiffSha = $null
    $script:DirtyDiffBytes = $null
    $script:DirtyRecorded = $false
    if ($Baseline) {
        $script:BaselinePath = Get-FullPath $Baseline
        if (-not (Test-Path -LiteralPath $script:BaselinePath -PathType Leaf)) {
            throw "soak baseline not found: $script:BaselinePath"
        }
        try {
            $baselineDoc = Get-Content -LiteralPath $script:BaselinePath -Raw | ConvertFrom-Json -ErrorAction Stop
            if ([string]$baselineDoc.schema -ne "ferrous.soak" -or [int]$baselineDoc.version -ne 1) {
                throw "not a ferrous.soak v1 document"
            }
        } catch {
            throw ("soak baseline is not a ferrous.soak v1 document: {0} ({1})" -f
                $script:BaselinePath, $_.Exception.Message)
        }
    }

    $script:Commit = Get-CommitInfo
    $script:DirtyLines = Get-DirtyLines
    $script:Dirty = $script:DirtyLines.Count -gt 0

    $existingReport = Join-Path $script:OutDir "acceptance.json"
    if (Test-Path -LiteralPath $existingReport) {
        if (-not $Stage) {
            if ($DryRun) {
                Add-NoteLine "an acceptance.json already exists in $script:OutDir; a real run would refuse without -Stage (or a new -OutDir)"
            } else {
                throw "an acceptance.json already exists in $script:OutDir; use -Stage to resume or choose a new -OutDir"
            }
        } else {
            try {
                $script:PrioredReport = Get-Content -LiteralPath $existingReport -Raw | ConvertFrom-Json -ErrorAction Stop
            } catch {
                throw "existing acceptance.json is not readable: $($_.Exception.Message)"
            }
            if ([string]$script:PrioredReport.schema -ne "ferrous.acceptance" -or [int]$script:PrioredReport.version -ne 1) {
                throw "existing acceptance.json is not ferrous.acceptance v1"
            }
            if ($script:Commit.id -ne "unknown" -and $script:PrioredReport.commit.id -ne "unknown" -and
                $script:PrioredReport.commit.id -ne $script:Commit.id) {
                throw ("existing bundle is for commit {0}; HEAD is {1}; start a new -OutDir" -f
                    $script:PrioredReport.commit.id, $script:Commit.id)
            }
        }
    }

    if ($script:Dirty -and $Mode -eq "Full" -and -not $AllowDirty -and -not $SelfTest) {
        if ($DryRun) {
            Add-NoteLine ("dirty working tree ({0} status entries); a real Full run refuses unless -AllowDirty" -f $script:DirtyLines.Count)
        } else {
            Write-Host "refusing a Full acceptance bundle on a dirty working tree:" -ForegroundColor Red
            $script:DirtyLines | Select-Object -First 30 | ForEach-Object { Write-Host ("  " + $_) -ForegroundColor Red }
            Write-Host "  Commit/freeze the tree, or pass -AllowDirty to record the diff (not release evidence)." -ForegroundColor Red
            exit 3
        }
    }
    if (-not $Git -and $Mode -eq "Full" -and -not $DryRun) {
        throw "git is not available; a Full bundle needs the commit id"
    }

    $selected = @(Get-SelectedStages)
    if ($selected.Count -eq 0) { throw "no stages selected" }
    $needsShell = @($selected | Where-Object { $script:NeedsShell -contains $_ })
    if ($needsShell.Count -gt 0 -and -not $SelfTest) {
        $live = @(Get-Process -Name "ferrous_qt" -ErrorAction SilentlyContinue)
        $verifyName = [System.IO.Path]::GetFileNameWithoutExtension($script:VerifyExePath)
        if ($verifyName -and $verifyName -ne "ferrous_qt") {
            $live += @(Get-Process -Name $verifyName -ErrorAction SilentlyContinue)
        }
        if ($live.Count -gt 0) {
            if ($DryRun) {
                Add-NoteLine ("a ferrous_qt is live ({0}); a real run refuses before {1}" -f
                    (($live | ForEach-Object { $_.Id }) -join ", "), ($needsShell -join ", "))
            } else {
                Write-Host ("refusing: another ferrous_qt is live ({0}); close it before {1}." -f
                    (($live | ForEach-Object { $_.Id }) -join ", "), ($needsShell -join ", ")) -ForegroundColor Red
                Write-Host "  The shell holds the single-instance profile lock and the global hotkey." -ForegroundColor Red
                exit 3
            }
        }
    }

    $allStages = if ($SelfTest) { @("selftest-pass", "selftest-fail") } else { $script:StageOrder }
    if ($DryRun) {
        Write-Host ("Ferrous Studio acceptance - {0} - DRY RUN" -f $(if ($SelfTest) { "SelfTest" } else { $Mode })) -ForegroundColor Cyan
        Write-Host ("commit:   {0} ({1})" -f $script:Commit.id, $script:Commit.branch)
        Write-Host ("dirty:    {0}" -f $(if ($script:Dirty) { "yes ($($script:DirtyLines.Count) entries)" } else { "no" }))
        Write-Host ("out:      {0}" -f $script:OutDir)
        Write-Host ("verify:   {0}" -f $script:VerifyExePath)
        Write-Host ("package:  {0}" -f $script:PackageOutputPath)
        Write-Host ("sign:     {0}" -f $(if ($Sign) { "on" } else { "off" }))
        Write-Host ("soak:     {0}" -f $(if ($selected -contains "soak-app") { "$(Get-StageMinutes) min" } else { "not selected" }))
        Write-Host ("baseline: {0}" -f $(if ($script:BaselinePath) { $script:BaselinePath } else { "off" }))
        Write-Host ""
        foreach ($name in $allStages) {
            $info = Get-StageInfo $name
            $isSelected = $selected -contains $name
            $reason = if ($isSelected) { "" }
                elseif ($SelfTest) { "not selected" }
                elseif ($Stage) { "not selected (-Stage $Stage)" }
                elseif ($From -or $To) { "outside -From/-To" }
                elseif ($Mode -eq "Quick") { "not in Quick" }
                else { "not selected" }
            $stageIndex = (Get-StageIndex $name) + 1
            Write-Host ("[{0}] {1,-16} {2,-5} {3}" -f $stageIndex, $name,
                $(if ($isSelected) { "RUN" } else { "SKIP" }), $info.duration)
            if ($reason) { Write-Host ("    reason:   {0}" -f $reason) }
            Write-Host ("    command:  {0}" -f $info.command)
            Write-Host ("    artifact: {0}" -f $info.artifact)
            Write-Host ("    pass:     {0}" -f $info.passRule)
        }
        Write-Host ""
        Write-Host "dry run: no stage was executed, no bundle/log was written, ferrous_qt was not started." -ForegroundColor Cyan
        exit 0
    }

    New-Item -ItemType Directory -Path $script:OutDir -Force | Out-Null
    New-Item -ItemType Directory -Path $script:LogsDir -Force | Out-Null
    New-Item -ItemType Directory -Path $script:PackageOutputPath -Force | Out-Null

    $runLockPath = Join-Path $env:TEMP "ferrous-acceptance.lock"
    try {
        $script:RunLock = [System.IO.File]::Open($runLockPath, [System.IO.FileMode]::OpenOrCreate,
            [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
        $lockBytes = [System.Text.Encoding]::UTF8.GetBytes("pid=$PID started=$(Get-Date -Format o)`n")
        $script:RunLock.Write($lockBytes, 0, $lockBytes.Length)
        $script:RunLock.Flush()
    } catch {
        throw "another acceptance run holds $runLockPath"
    }

    if ($script:Dirty -and -not $SelfTest) {
        $evidence = Get-WorkingTreeEvidence $script:DirtyStatusPath $script:DirtyDiffPath
        $script:DirtyStatusSha = $evidence.statusSha256
        $script:DirtyDiffSha = $evidence.diffSha256
        $script:DirtyDiffBytes = $evidence.diffBytes
        $script:DirtyRecorded = $true
    }

    if ($script:PrioredReport) {
        foreach ($prior in @($script:PrioredReport.stages)) {
            $script:Results.Add([ordered]@{
                    index = [int]$prior.index
                    name = [string]$prior.name
                    title = [string]$prior.title
                    state = [string]$prior.state
                    reason = [string]$prior.reason
                    startedAt = $prior.startedAt
                    endedAt = $prior.endedAt
                    durationSeconds = $prior.durationSeconds
                    command = [string]$prior.command
                    artifact = [string]$prior.artifact
                    passRule = [string]$prior.passRule
                    log = [string]$prior.log
                    measured = $prior.measured
                    artifacts = @($prior.artifacts)
                    notes = @($prior.notes)
                })
        }
        Add-NoteLine ("resuming bundle {0}; selected stage replaces its prior result" -f $script:OutDir)
        if ($Stage -eq "package") {
            foreach ($dependent in @("installer", "payload-audit")) {
                $priorDependent = Get-Result $dependent
                if ($priorDependent) {
                    [void]$script:Results.Remove($priorDependent)
                    Add-NoteLine ("resuming package invalidated the prior {0} result; run -Stage {0} to refresh it" -f $dependent)
                }
            }
        }
    }

    $slot = 0
    foreach ($name in $selected) {
        $slot++
        Write-Step ("[{0}/{1}] {2}" -f $slot, $selected.Count, $name)
        $result = Invoke-Stage $name
        $existing = Get-Result $name
        if ($existing) {
            [void]$script:Results.Remove($existing)
        }
        $script:Results.Add($result)
        $stateColor = switch ($result.state) { "PASS" { "Green" } "FAIL" { "Red" } "PARTIAL" { "Yellow" } default { "DarkYellow" } }
        Write-Host ("    {0} ({1} s) {2}" -f $result.state, $result.durationSeconds, $result.reason) -ForegroundColor $stateColor
    }

    $verdict = Get-OverallVerdict
    $exitCode = switch ($verdict) { "PASS" { 0 } "FAIL" { 1 } "PARTIAL" { 2 } default { 2 } }
    $paths = Write-Reports $verdict $exitCode
    Write-Host ""
    Write-Host ("ACCEPTANCE: {0} (exit {1})" -f $verdict, $exitCode) -ForegroundColor $(if ($verdict -eq "PASS") { "Green" } elseif ($verdict -eq "FAIL") { "Red" } else { "Yellow" })
    Write-Host ("report: {0}" -f $paths.Json)
    Write-Host ("summary: {0}" -f $paths.Markdown)
    Write-Host ("logs:   {0}" -f $script:LogsDir)
    exit $exitCode
} catch {
    Write-Host ("acceptance setup error: {0}" -f $_.Exception.Message) -ForegroundColor Red
    exit 3
} finally {
    if ($script:VerifyLock) { try { $script:VerifyLock.Dispose() } catch { } }
    if ($script:RunLock) {
        try { $script:RunLock.Dispose() } catch { }
        $runLockPath = Join-Path $env:TEMP "ferrous-acceptance.lock"
        try { Remove-Item -LiteralPath $runLockPath -Force -ErrorAction SilentlyContinue } catch { }
    }
}