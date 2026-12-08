# Honest GPU measurement for the probes.
#
# Two instruments, always reported together:
#
#   * per-engine `GPU Engine(*)\Utilization Percentage` filtered to one pid. Read with one
#     PerformanceCounter per instance path, the instance set re-enumerated on every sample, and
#     each sample validated before it is used: a counter that the provider rejects (NextSample
#     throws), a delta window under -MinWindowSeconds, or a value outside 0..100 is discarded and
#     counted. This is the only instrument with per-process attribution, and the only one with
#     sub-percent resolution, but it is a *scheduling* counter: on D3D12 it can read several times
#     higher than the card's own utilisation (whole-GPU nvidia-smi), and a summed reading across
#     churning instances is not a percentage of anything.
#
#   * whole-GPU `nvidia-smi --query-gpu=utilization.gpu`. Integer percent, whole card, so it is
#     only meaningful when the app is the only non-system GPU process. The process list that
#     nvidia-smi returns is recorded on every sample so a number that disagrees has context.
#
# The probes gate on the per-engine counter (invalid fraction and their own thresholds) and report
# the whole-GPU figure beside it. `Select-GpuMethod` says which number a report should lead with.

function Get-GpuEngineInstanceNames([int]$ProcessId) {
    $category = [System.Diagnostics.PerformanceCounterCategory]::new('GPU Engine')
    $names = @($category.GetInstanceNames())
    if ($ProcessId -gt 0) {
        $pattern = '^pid_' + $ProcessId + '_'
        $names = @($names | Where-Object { $_ -match $pattern })
    }
    return $names
}

function New-GpuEngineSampler([int]$ProcessId) {
    $set = [pscustomobject]@{
        Pid        = $ProcessId
        Counters   = [System.Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)
        Available  = $false
        LastError  = ''
        Enumerated = 0
        Added      = 0
        Removed    = 0
    }
    [void](Update-GpuEngineSampler $set)
    return $set
}

function Update-GpuEngineSampler($Set) {
    if ($Set.Pid -le 0) { return $false }
    try {
        $names = @(Get-GpuEngineInstanceNames $Set.Pid)
    } catch {
        $Set.LastError = $_.Exception.Message
        return $false
    }
    $Set.Available = $true
    $Set.Enumerated++
    $wanted = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($name in $names) {
        [void]$wanted.Add($name)
        if ($Set.Counters.ContainsKey($name)) { continue }
        $counter = $null
        try {
            $counter = [System.Diagnostics.PerformanceCounter]::new(
                'GPU Engine', 'Utilization Percentage', $name, $true)
            # Prime: the first sample has no delta. `Prev` is what the next read is compared with.
            $prev = $counter.NextSample()
            $Set.Counters[$name] = [pscustomobject]@{ Counter = $counter; Prev = $prev }
            $Set.Added++
        } catch {
            if ($counter) { try { $counter.Dispose() } catch { } }
            $Set.LastError = $_.Exception.Message
        }
    }
    foreach ($name in @($Set.Counters.Keys)) {
        if ($wanted.Contains($name)) { continue }
        try { $Set.Counters[$name].Counter.Dispose() } catch { }
        [void]$Set.Counters.Remove($name)
        $Set.Removed++
    }
    return $true
}

function Read-GpuEngineSampler($Set, [double]$MinWindowSeconds = 0.2) {
    # Re-enumerate on every sample: the set of GPU engines a process has changes with its queues,
    # and a cached path that no longer exists is the churn that produces invalid deltas.
    [void](Update-GpuEngineSampler $Set)
    $sum = 0.0
    $max = 0.0
    $sum3d = 0.0
    $max3d = 0.0
    $engines = 0
    $invalid = 0
    $total = 0
    foreach ($name in @($Set.Counters.Keys)) {
        $entry = $Set.Counters[$name]
        $total++
        $is3d = ($name -match 'engtype_3[Dd]$')
        $cur = $null
        try {
            $cur = $entry.Counter.NextSample()
        } catch {
            # The provider itself rejected the sample ("The data in one of the performance counter
            # samples is not valid"): discard the engine and let the next enumeration recreate it.
            $invalid++
            try { $entry.Counter.Dispose() } catch { }
            [void]$Set.Counters.Remove($name)
            continue
        }
        $prev = $entry.Prev
        $entry.Prev = $cur
        if ($null -eq $prev) { $invalid++; continue }
        $freq = [double]$cur.SystemFrequency
        if ($freq -le 0) { $freq = [double]$cur.CounterFrequency }
        if ($freq -le 0) { $invalid++; continue }
        $window = ([double]$cur.TimeStamp - [double]$prev.TimeStamp) / $freq
        if ($window -lt $MinWindowSeconds) {
            # Too short a delta: exactly the interval churn creates, and the case that reads 99 %
            # for 4 % of work. Discard it; the next sample has a full window.
            $invalid++
            continue
        }
        try {
            $value = [double][System.Diagnostics.CounterSample]::Calculate($prev, $cur)
        } catch {
            $invalid++
            continue
        }
        if ($value -lt 0.0 -or $value -gt 100.0 -or [double]::IsNaN($value)) {
            $invalid++
            continue
        }
        $engines++
        $sum += $value
        if ($value -gt $max) { $max = $value }
        if ($is3d) {
            $sum3d += $value
            if ($value -gt $max3d) { $max3d = $value }
        }
    }
    return [pscustomobject]@{
        Sum       = $sum
        Max       = $max
        Sum3D     = $sum3d
        Max3D     = $max3d
        Engines   = $engines
        Invalid   = $invalid
        Total     = $total
        Available = $Set.Available
        Error     = $Set.LastError
    }
}

function Dispose-GpuEngineSampler($Set) {
    if ($null -eq $Set) { return }
    foreach ($entry in $Set.Counters.Values) {
        try { $entry.Counter.Dispose() } catch { }
    }
    $Set.Counters.Clear()
}

# ---------------------------------------------------------------- whole-GPU (nvidia-smi)

function Get-NvidiaSmiPath {
    $cmd = Get-Command nvidia-smi -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $fallback = Join-Path $env:ProgramFiles 'NVIDIA Corporation\NVSMI\nvidia-smi.exe'
    if (Test-Path -LiteralPath $fallback) { return $fallback }
    return $null
}

function Get-OtherGpuProcesses($Processes, [int]$SelfId) {
    return @($Processes | Where-Object { $_.Pid -ne $SelfId })
}

function Read-WholeGpu([int]$ProcessId = 0) {
    $exe = Get-NvidiaSmiPath
    if (-not $exe) {
        return [pscustomobject]@{
            Available = $false; Percent = $null; EncoderPercent = $null
            Name = ''; Driver = ''; Processes = @(); OtherProcesses = @()
            OtherUserProcesses = @(); OnlyUserApp = $false
            Error = 'nvidia-smi not found'
        }
    }
    try {
        $line = @(& $exe --query-gpu=name,driver_version,utilization.gpu,utilization.encoder --format=csv,noheader,nounits 2>$null | Select-Object -First 1)
        if (-not $line -or -not $line[0]) { throw 'nvidia-smi returned no GPU rows' }
        $fields = @($line[0] -split ',' | ForEach-Object { $_.Trim() })
        $procs = @()
        try {
            $procLines = @(& $exe --query-compute-apps=pid,process_name,used_memory --format=csv,noheader,nounits 2>$null)
            foreach ($pl in $procLines) {
                if (-not $pl) { continue }
                $p = @($pl -split ',' | ForEach-Object { $_.Trim() })
                if ($p.Count -lt 2 -or -not ($p[0] -match '^\d+$')) { continue }
                $path = $p[1]
                $procs += [pscustomobject]@{
                    Pid       = [int]$p[0]
                    Name      = $path
                    IsSelf    = ([int]$p[0] -eq $ProcessId)
                    IsSystem  = ($path -match '^[A-Za-z]:\\Windows\\')
                }
            }
        } catch { }
        $others = @($procs | Where-Object { -not $_.IsSelf })
        $otherUsers = @($others | Where-Object { -not $_.IsSystem })
        return [pscustomobject]@{
            Available          = $true
            Percent            = [double]$fields[2]
            EncoderPercent     = [double]$fields[3]
            Name               = $fields[0]
            Driver             = $fields[1]
            Processes          = @($procs)
            OtherProcesses     = $others
            OtherUserProcesses = $otherUsers
            OnlyUserApp        = ($otherUsers.Count -eq 0)
            Error              = ''
        }
    } catch {
        return [pscustomobject]@{
            Available = $false; Percent = $null; EncoderPercent = $null
            Name = ''; Driver = ''; Processes = @(); OtherProcesses = @()
            OtherUserProcesses = @(); OnlyUserApp = $false
            Error = $_.Exception.Message
        }
    }
}

function Format-OtherGpuProcesses($Whole, [int]$Max = 6) {
    if (-not $Whole -or -not $Whole.Available) { return 'n/a' }
    $others = @($Whole.OtherProcesses)
    if ($others.Count -eq 0) { return 'none listed' }
    $shown = @($others | Select-Object -First $Max | ForEach-Object { "{0} ({1})" -f $_.Pid, (Split-Path -Leaf $_.Name) })
    $suffix = if ($others.Count -gt $Max) { " +$($others.Count - $Max) more" } else { '' }
    return ($shown -join ', ') + $suffix
}

function Select-GpuMethod($Whole) {
    if ($Whole -and $Whole.Available -and $Whole.OnlyUserApp) {
        return 'nvidia-smi whole-GPU (the app is the only non-system GPU process)'
    }
    if ($Whole -and $Whole.Available) {
        return 'per-process GPU Engine counters (status-checked; other GPU processes are running, see the process list)'
    }
    return 'per-process GPU Engine counters (nvidia-smi unavailable; status-checked, instance set re-enumerated every sample)'
}

function Format-GpuMethodLine($Engine, $Whole, [string]$InvalidSummary = '') {
    $engineText = if ($Engine) {
        "per-process GPU Engine sum {0:N3} % ({1} engine(s))" -f $Engine.Sum, $Engine.Engines
    } else { 'per-process GPU Engine counters not read' }
    $wholeText = if ($Whole -and $Whole.Available) {
        "whole-GPU nvidia-smi {0:N0} %" -f $Whole.Percent
    } else {
        'whole-GPU nvidia-smi unavailable'
    }
    $invalidText = if ($InvalidSummary) { "; $InvalidSummary" } else { '' }
    return ("gpu method: {0}; {1}{2}; other GPU processes: {3}" -f
        (Select-GpuMethod $Whole), $engineText, $wholeText, (Format-OtherGpuProcesses $Whole)) +
        $invalidText
}
