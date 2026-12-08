# Audit (and, on request, migrate) the profiles in %APPDATA%\Ferrous Studio\profiles.
#
# Read-only by default: -DryRun is implied unless -Apply is given, and a dry run writes nothing -
# not even a .bak. The migration itself is NOT implemented here: this script shells out to
# `cargo run -q -p ferrous-core --example settings_migrate`, which calls the same
# `ferrous_core::Settings::migrate` + `paths::write_atomic` the app uses on load. PowerShell only
# finds the files, refuses to run while Ferrous is open, formats the table and gates the result.
#
#   pwsh -File tools/settings-migrate.ps1              # dry run: what would change, writes nothing
#   pwsh -File tools/settings-migrate.ps1 -Apply       # migrate the profiles (keeps each .json.bak)
#   pwsh -File tools/settings-migrate.ps1 -ProfilesDir D:\copy\profiles
#
# RESULT=PASS unless a profile would be rewritten and the row does not say why (or a write failed).
param(
    [switch]$Apply,
    [string]$ProfilesDir = "$env:APPDATA\Ferrous Studio\profiles"
)
$ErrorActionPreference = "Stop"
$dryRun = -not $Apply

# Never touch %APPDATA% while the app holds the profiles open.
$running = @(Get-Process -Name "ferrous" -ErrorAction SilentlyContinue)
if ($running.Count -gt 0) {
    Write-Host "REFUSED: Ferrous Studio is running (pid $($running.Id -join ', ')). Close it and run again." -ForegroundColor Yellow
    Write-Host "RESULT=FAIL (a profile could not be audited safely)"
    exit 2
}
if (-not (Test-Path $ProfilesDir)) {
    Write-Host "REFUSED: no profiles folder at $ProfilesDir" -ForegroundColor Yellow
    Write-Host "RESULT=FAIL (nothing to audit)"
    exit 2
}

# Profiles (`<name>.json`) and the backups beside them (`<name>.json.bak`, `.bak-<tag>`, `.bad`).
# Backups are audited and reported, and are never written, even with -Apply.
$files = Get-ChildItem -Path $ProfilesDir -File |
    Where-Object { $_.Name -match '\.json' } |
    Sort-Object Name
if ($files.Count -eq 0) {
    Write-Host "no profile files in $ProfilesDir"
    Write-Host "RESULT=PASS (nothing to migrate)"
    exit 0
}

$mode = if ($dryRun) { "--dry-run" } else { "--apply" }
Write-Host ("settings-migrate: {0} file(s) in {1} ({2})" -f $files.Count, $ProfilesDir, $(if ($dryRun) { "dry run, writes nothing" } else { "APPLY - migrated profiles keep a .json.bak" }))

$args = @("run", "-q", "-p", "ferrous-core", "--example", "settings_migrate", "--", $mode) + ($files | ForEach-Object { $_.FullName })
$lines = & cargo @args 2>&1
if ($LASTEXITCODE -ne 0) {
    $lines | Select-Object -Last 20 | ForEach-Object { Write-Host $_ }
    Write-Host "RESULT=FAIL (the audit example failed to run)"
    exit 2
}

$rows = @($lines | Where-Object { $_ -match '^\s*\{' } | ForEach-Object { $_ | ConvertFrom-Json })

$table = $rows | ForEach-Object {
    $change = if ($_.changes.Count -gt 0) {
        ($_.changes | ForEach-Object { "$($_.key) $($_.from) -> $($_.to)" }) -join ', '
    } elseif ($_.why) {
        "$($_.why), no values changed"
    } else {
        "-"
    }
    $version = if ($null -eq $_.version) { "?" } else { "v$($_.version)" }
    [pscustomobject]@{
        Name      = $_.name
        Kind      = $_.kind
        Version   = $version
        Change    = $change
        Action    = $_.action
        Write     = $(if ($_.write) { $_.write } else { "" })
    }
}
$table | Format-Table -AutoSize -Wrap | Out-String -Width 240 | Write-Host

# FAIL means: a profile would be rewritten and the summary does not say why, or a write failed.
$problems = @()
foreach ($row in $rows) {
    if ($row.action -eq "migrate" -and -not $row.why) {
        $problems += "$($row.file): would be rewritten with no reason given"
    }
    if ($row.write -and $row.write -ne "written") {
        $problems += "$($row.file): $($row.write)"
    }
}
$migrate = @($rows | Where-Object { $_.action -eq "migrate" }).Count
$current = @($rows | Where-Object { $_.action -eq "current" }).Count
$newer = @($rows | Where-Object { $_.action -eq "newer" }).Count
$damaged = @($rows | Where-Object { $_.action -eq "damaged" }).Count
Write-Host ("profiles: {0} would migrate, {1} current, {2} newer, {3} damaged; {4}" -f $migrate, $current, $newer, $damaged, $(if ($dryRun) { "nothing written" } else { "$migrate written" }))
if ($problems.Count -gt 0) {
    $problems | ForEach-Object { Write-Host "  ! $_" -ForegroundColor Red }
    Write-Host "RESULT=FAIL"
    exit 1
}
Write-Host "RESULT=PASS"
exit 0
