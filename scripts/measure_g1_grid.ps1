# G1 Throughput Grid Benchmark Runner
param(
    [string]$ServerBinary = "",
    [int]$DecoderThreads = 2,
    [string]$HddMode = "auto",
    [string]$BudgetsStr = "1,4,6,12",
    [int]$Port = 18090,
    [string]$Label = "",
    [int]$Runs = 1,
    [ValidateRange(64, 65536)][int]$MemoryLimitMB = 4096,
    [ValidateRange(1, 100)][int]$MemoryWarningPercent = 75
)

$Budgets = $BudgetsStr.Split(",") | ForEach-Object { [int]$_.Trim() }

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$repoRoot = $PSScriptRoot | Split-Path -Parent
$targetDir = Join-Path $repoRoot 'target/release'

if (-not $ServerBinary) {
    $ServerBinary = Join-Path $targetDir 'dupesift-server.exe'
}
if (-not (Test-Path $ServerBinary)) {
    throw "Server binary not found: $ServerBinary"
}

if (-not $Label) {
    $Label = "t${DecoderThreads}_${HddMode}"
}

$ffmpegDir = if ($env:DUPESIFT_FFMPEG_DIR) { $env:DUPESIFT_FFMPEG_DIR } else { Join-Path $repoRoot 'vendor/ffmpeg/windows-x86_64' }
$corpusDir = Join-Path $repoRoot 'data/eval/corpus'

. (Join-Path $PSScriptRoot 'eval-priority.ps1')
. (Join-Path $PSScriptRoot 'eval-common.ps1')

# CPU accounting. Process.TotalProcessorTime and Job object times are tick-sampled and undercounted FFmpeg
# 2-7x (2026-11-13); the previous helper also read the job user-time *limit* (PerJobUserTimeLimit), not usage.
# Parent: exact cycle count of the live server process. Total: PDH processor utility sampled during the run
# (whole machine, so measure in an exclusive window), divided by processor performance to remove clock boost.
if (-not ([System.Management.Automation.PSTypeName]'CpuCycles').Type) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class CpuCycles {
    [DllImport("kernel32.dll")]
    public static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
}
'@
}
$baseGhz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed / 1000
function Get-ProcessCpuMs($p) {
    [UInt64]$c = 0
    [void][CpuCycles]::QueryProcessCycleTime($p.Handle, [ref]$c)
    $c / 1e6 / $baseGhz
}


function Run-GridPoint([int]$budget, [int]$runIdx) {
    $runDir = Join-Path $repoRoot "test-results/first-scan/g1_run_${Label}_b${budget}_r${runIdx}"
    $runDir = Initialize-EvalRunDir -RunDir $runDir -InputFolder $corpusDir -RepoRoot $repoRoot

    $env:DUPESIFT_DATA_DIR = $runDir
    $env:DUPESIFT_HOST = '127.0.0.1'
    $env:DUPESIFT_PORT = "$Port"
    $env:DUPESIFT_HEADLESS = '1'
    $env:DUPESIFT_FFMPEG_DIR = $ffmpegDir
    $env:DUPESIFT_HDD_MODE = $HddMode
    $env:RUST_LOG = 'warn,dupesift_server=info'


    Write-Host "`n>>> [DecoderThreads=$DecoderThreads, HddMode=$HddMode, Budget=$budget, Run=$runIdx] Starting server..."
    $session = Start-EvalServer $ServerBinary $repoRoot $runDir $Port $MemoryLimitMB $MemoryWarningPercent
    $proc = $session.Process
    $priorityJob = $session.Job

    $peakFfmpeg = 0
    $parentCpuStart = Get-ProcessCpuMs $proc

    try {
        Wait-EvalReady $session.Base { Test-EvalMemory $session }

        # Apply settings
        # set_settings takes only the changed fields (IPC v63). Folders are added/removed, not replaced.
        $current = Invoke-Rpc $session 'get_settings'
        $patch = @{
            add_folders = @($corpusDir)
            learned_analysis_enabled = $false
            cpu_throttle = 'full'
            idle_worker_count = $budget
        }
        $stale = @($current.scan_folders | Where-Object { $_ -ne $corpusDir })
        if ($stale.Count -gt 0) { $patch.remove_folders = $stale }
        Invoke-Rpc $session 'set_settings' @{ settings = $patch } | Out-Null

        # Start indexing
        Start-EvalIndexCommand $session

        $cpuSampler = Start-Job {
            # Emit plain numbers: CounterSamples does not survive the job's deserialization.
            Get-Counter '\Processor Information(_Total)\% Processor Utility', '\Processor Information(_Total)\% Processor Performance' -SampleInterval 1 -Continuous |
                ForEach-Object {
                    $f = ($_.CounterSamples | Where-Object Path -like '*performance').CookedValue
                    if ($f -gt 0) { [math]::Min(1.0, ($_.CounterSamples | Where-Object Path -like '*utility').CookedValue / $f) }
                }
        }
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $stable = 0
        $deadline = (Get-Date).AddMinutes(15)

        while ($stable -lt 3) {
            if ((Get-Date) -gt $deadline) { throw "Indexing timed out (15min)" }

            # Sample active FFmpeg child processes of this server (10 samples per second)
            for ($s = 0; $s -lt 5; $s++) {
                $ffmpegCount = (Get-CimInstance Win32_Process -Filter "ParentProcessId = $($proc.Id) and (Name = 'ffmpeg.exe' or Name = 'ffmpeg')" -ErrorAction SilentlyContinue | Measure-Object).Count
                if ($ffmpegCount -gt $peakFfmpeg) { $peakFfmpeg = $ffmpegCount }
                Start-Sleep -Milliseconds 200
            }

            $p = Invoke-Rpc $session 'daemon_progress'
            $e = Invoke-Rpc $session 'engine_status'
            $queued = $p.pending + $p.running + $p.partial_pending + $p.partial_running
            $busy = $p.folder_scanning -or $queued -gt 0 -or $e.matching
            if ($p.done -ge 140 -and -not $busy) {
                # The wall time ends at the first idle check, not after the confirmation polls.
                if ($stable -eq 0) { $idleMs = $sw.ElapsedMilliseconds }
                $stable++
            } else {
                $stable = 0
            }
            Write-Host ("  [Elapsed {0:N1}s] Pending {1} Running {2} Done {3} Partial {4}/{5} ActiveFFmpeg {6} (Peak {7})" -f `
                ($sw.ElapsedMilliseconds / 1000.0), $p.pending, $p.running, $p.done, $p.partial_pending, $p.partial_running, $ffmpegCount, $peakFfmpeg)
        }
        $sw.Stop()

        $wallSec = [math]::Round($idleMs / 1000.0, 2)
        $filesPerSec = [math]::Round(140.0 / $wallSec, 2)
        $parentCpuMs = [math]::Round((Get-ProcessCpuMs $proc) - $parentCpuStart, 1)
        Stop-Job $cpuSampler
        $busyFractions = @(Receive-Job $cpuSampler)
        Remove-Job $cpuSampler
        # Each sample covers 1 s of the whole machine; checked against 6 FFmpeg decodes (exact 118.6 CPU-s) at about +5%.
        $busySum = ($busyFractions | Measure-Object -Sum).Sum
        $totalJobCpuMs = [math]::Round($busySum * [Environment]::ProcessorCount * 1000, 1)
        $peakMemBytes = [dupesiftEvalPriority]::PeakCommitted($priorityJob)
        $peakMemMB = [math]::Round($peakMemBytes / 1MB, 1)
        $coordinatorRatio = if ($totalJobCpuMs -gt 0) { [math]::Round($parentCpuMs / $totalJobCpuMs * 100, 1) } else { 0.0 }

        $res = [ordered]@{
            threads = $DecoderThreads
            hdd_mode = $HddMode
            budget = $budget
            run = $runIdx
            wall_sec = $wallSec
            files_per_sec = $filesPerSec
            parent_cpu_ms = $parentCpuMs
            total_cpu_ms = $totalJobCpuMs
            active_ffmpeg_peak = $peakFfmpeg
            peak_mem_mb = $peakMemMB
            coordinator_cpu_pct = $coordinatorRatio
        }
        Write-Host ">>> Completed: $($res | ConvertTo-Json -Compress)"
        return $res
    } finally {
        Stop-EvalServer $session -Force
    }
}

$results = @()
foreach ($b in $Budgets) {
    for ($r = 1; $r -le $Runs; $r++) {
        $res = Run-GridPoint $b $r
        $results += $res
    }
}

$outDir = "test-results/first-scan"
if (-not (Test-Path $outDir)) { New-Item -ItemType Directory -Force $outDir | Out-Null }
$outJson = Join-Path $outDir "g1-grid-${Label}.json"
$results | ConvertTo-Json -Depth 4 | Set-Content -Encoding UTF8 $outJson
Write-Host "`nSaved grid results to $outJson"
