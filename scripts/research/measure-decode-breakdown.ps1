# Standalone FFmpeg decode stage breakdown, streamhash cost, and multi-slot tail-idle measurement.
# Follows docs/performance-maintenance.md measurement rules:
#   - BelowNormal process priority
#   - QueryProcessCycleTime on Windows for accurate FFmpeg CPU seconds
#   - Alternating rounds across modes
#   - Exact product arguments from uniform_stream.rs and precise/decode.rs
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string[]]$Files,
    [ValidateSet('ablation', 'tail')]
    [string]$Action = 'ablation',
    [string[]]$Modes = @('decode_null', 'filter_null', 'pipe_raw', 'precise_rgb', 'streamhash', 'ffprobe'),
    [int]$Rounds = 3,
    [int]$Parallel = 6,
    [Parameter(Mandatory)][string]$OutCsv
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$onWindows = $env:OS -eq 'Windows_NT'

$ffDir = $env:DUPESIFT_FFMPEG_DIR
if (-not $ffDir) {
    $ffDir = Join-Path $repo "vendor/ffmpeg/$(if ($onWindows) { 'windows-x86_64' } else { 'linux-x86_64' })"
}
$exe = if ($onWindows) { '.exe' } else { '' }
$ffmpeg = Join-Path $ffDir "ffmpeg$exe"
$ffprobe = Join-Path $ffDir "ffprobe$exe"
if (-not (Test-Path $ffmpeg)) { throw "FFmpeg not found: $ffmpeg" }

if ($onWindows) {
    [Diagnostics.Process]::GetCurrentProcess().PriorityClass = [Diagnostics.ProcessPriorityClass]::BelowNormal
    if (-not ('DecodeBreakdownCycles' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DecodeBreakdownCycles {
    [DllImport("kernel32.dll")]
    public static extern bool QueryProcessCycleTime(IntPtr h, out ulong c);
}
'@
    }
    $ghz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed / 1000.0
}

function Quote-Arg([string]$a) {
    if ($a -match '[\s''"]') { '"' + $a.Replace('"', '\"') + '"' } else { $a }
}

function Get-ModeSpec([string]$mode, [string]$path) {
    switch ($mode) {
        'decode_null' {
            @{
                Exe = $ffmpeg
                Args = @(
                    '-v', 'error', '-hide_banner', '-nostdin',
                    '-skip_frame', 'noref', '-skip_loop_filter', 'all',
                    '-threads:v', '2', '-i', $path,
                    '-map', '0:v:0', '-an', '-f', 'null', '-'
                )
            }
        }
        'filter_null' {
            @{
                Exe = $ffmpeg
                Args = @(
                    '-v', 'info', '-hide_banner', '-nostdin',
                    '-skip_frame', 'noref', '-skip_loop_filter', 'all',
                    '-threads:v', '2', '-i', $path,
                    '-map', '0:v:0', '-an', '-vf',
                    "select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',showinfo,setparams=color_primaries=unknown:color_trc=unknown,format=gray",
                    '-filter_threads', '1', '-threads:v', '1',
                    '-fps_mode', 'passthrough', '-f', 'null', '-'
                )
            }
        }
        'pipe_raw' {
            @{
                Exe = $ffmpeg
                Args = @(
                    '-v', 'info', '-hide_banner', '-nostdin',
                    '-skip_frame', 'noref', '-skip_loop_filter', 'all',
                    '-threads:v', '2', '-i', $path,
                    '-map', '0:v:0', '-an', '-vf',
                    "select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)',showinfo,setparams=color_primaries=unknown:color_trc=unknown,format=gray",
                    '-filter_threads', '1', '-threads:v', '1',
                    '-fps_mode', 'passthrough', '-f', 'rawvideo', '-pix_fmt', 'gray', '-'
                )
            }
        }
        'precise_rgb' {
            @{
                Exe = $ffmpeg
                Args = @(
                    '-v', 'error', '-hide_banner', '-nostdin',
                    '-threads:v', '2', '-i', $path,
                    '-map', '0:v:0', '-an', '-sn', '-dn', '-vf',
                    'fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=320:320',
                    '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-'
                )
            }
        }
        'streamhash' {
            @{
                Exe = $ffmpeg
                Args = @(
                    '-v', 'error', '-hide_banner', '-nostdin',
                    '-i', $path, '-map', '0:v:0', '-c:v', 'copy', '-f', 'streamhash', '-'
                )
            }
        }
        'ffprobe' {
            @{
                Exe = $ffprobe
                Args = @(
                    '-v', 'error', '-print_format', 'json', '-show_format', '-show_streams', $path
                )
            }
        }
        default { throw "Unknown mode: $mode" }
    }
}

function Start-One([string]$mode, [string]$path) {
    $spec = Get-ModeSpec $mode $path
    $psi = [Diagnostics.ProcessStartInfo]::new($spec.Exe)
    $psi.Arguments = ($spec.Args | ForEach-Object { Quote-Arg $_ }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = [Diagnostics.Process]::Start($psi)
    if ($onWindows) {
        try { $p.PriorityClass = [Diagnostics.ProcessPriorityClass]::BelowNormal } catch {}
    }
    [pscustomobject]@{
        P = $p
        H = $p.Handle
        Sw = $sw
        Mode = $mode
        Path = $path
        Err = $p.StandardError.ReadToEndAsync()
        Out = $p.StandardOutput.BaseStream.CopyToAsync([IO.Stream]::Null, 1048576)
    }
}

function Complete-One($job) {
    $job.Out.Wait()
    $job.P.WaitForExit()
    $job.Sw.Stop()
    $stderr = $job.Err.Result
    $cpu = if ($onWindows) {
        [UInt64]$c = 0
        [void][DecodeBreakdownCycles]::QueryProcessCycleTime($job.H, [ref]$c)
        $c / 1e9 / $ghz
    } else {
        $job.P.TotalProcessorTime.TotalSeconds
    }
    $frames = if ($job.Mode -in 'filter_null', 'pipe_raw') {
        ([regex]::Matches($stderr, 'pts_time:')).Count
    } else {
        0
    }
    $sizeBytes = (Get-Item -LiteralPath $job.Path).Length
    $exitCode = $job.P.ExitCode
    $job.P.Dispose()
    [pscustomobject]@{
        mode = $job.Mode
        file = [IO.Path]::GetFileName($job.Path)
        path = $job.Path
        size_bytes = $sizeBytes
        exit_code = $exitCode
        wall_s = [math]::Round($job.Sw.Elapsed.TotalSeconds, 6)
        cpu_s = [math]::Round($cpu, 6)
        frames = $frames
    }
}

$outDir = Split-Path -Parent $OutCsv
if ($outDir -and -not (Test-Path $outDir)) { New-Item -ItemType Directory -Force $outDir | Out-Null }

$rows = [Collections.Generic.List[object]]::new()

if ($Action -eq 'ablation') {
    for ($r = 1; $r -le $Rounds; $r++) {
        # Rotate mode order each round to cancel drift.
        $shift = ($r - 1) % $Modes.Count
        $orderedModes = @()
        for ($i = 0; $i -lt $Modes.Count; $i++) {
            $orderedModes += $Modes[($i + $shift) % $Modes.Count]
        }
        foreach ($m in $orderedModes) {
            Write-Host ("[Round {0}/{1}] Mode={2} ({3} files)" -f $r, $Rounds, $m, $Files.Count)
            foreach ($f in $Files) {
                $job = Start-One $m $f
                $res = Complete-One $job
                $res | Add-Member -NotePropertyName round -NotePropertyValue $r
                $rows.Add($res)
            }
        }
    }
} elseif ($Action -eq 'tail') {
    $pending = [Collections.Generic.List[string]]::new([string[]]$Files)
    $running = [Collections.Generic.List[object]]::new()
    $batchSw = [Diagnostics.Stopwatch]::StartNew()
    $queueEmptyAt = $null

    while ($pending.Count -gt 0 -or $running.Count -gt 0) {
        while ($running.Count -lt $Parallel -and $pending.Count -gt 0) {
            $path = $pending[0]
            $pending.RemoveAt(0)
            $startAt = $batchSw.Elapsed.TotalSeconds
            $job = Start-One 'pipe_raw' $path
            $running.Add([pscustomobject]@{ Job = $job; StartAt = $startAt })
            if ($pending.Count -eq 0 -and $null -eq $queueEmptyAt) {
                $queueEmptyAt = $batchSw.Elapsed.TotalSeconds
            }
        }
        $doneIdx = -1
        for ($i = 0; $i -lt $running.Count; $i++) {
            if ($running[$i].Job.P.HasExited -and $running[$i].Job.Out.IsCompleted) {
                $doneIdx = $i
                break
            }
        }
        if ($doneIdx -lt 0) {
            Start-Sleep -Milliseconds 10
            continue
        }
        $item = $running[$doneIdx]
        $running.RemoveAt($doneIdx)
        $res = Complete-One $item.Job
        $endAt = $batchSw.Elapsed.TotalSeconds
        $res | Add-Member -NotePropertyName parallel -NotePropertyValue $Parallel
        $res | Add-Member -NotePropertyName start_s -NotePropertyValue ([math]::Round($item.StartAt, 6))
        $res | Add-Member -NotePropertyName end_s -NotePropertyValue ([math]::Round($endAt, 6))
        $res | Add-Member -NotePropertyName queue_empty_s -NotePropertyValue ([math]::Round($(if ($null -ne $queueEmptyAt) { $queueEmptyAt } else { $endAt }), 6))
        $rows.Add($res)
    }
    $batchSw.Stop()
    $makespan = $batchSw.Elapsed.TotalSeconds
    $sumWall = ($rows | Measure-Object wall_s -Sum).Sum
    $totalSlotSec = $Parallel * $makespan
    $idleFrac = if ($totalSlotSec -gt 0) { 1.0 - ($sumWall / $totalSlotSec) } else { 0.0 }
    Write-Host ("Tail run Parallel={0}: files={1}, makespan={2:F2}s, sum_wall={3:F2}s, total_slot_s={4:F2}s, slot_idle={5:P2}, queue_empty={6:F2}s" -f $Parallel, $rows.Count, $makespan, $sumWall, $totalSlotSec, $idleFrac, $queueEmptyAt)
}

$rows | Export-Csv -LiteralPath $OutCsv -NoTypeInformation -Encoding UTF8
Write-Host "Wrote $($rows.Count) rows to $OutCsv"
