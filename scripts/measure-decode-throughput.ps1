# Fingerprint sample-stream decode throughput: CPU only, hardware only, or CPU + hardware sharing slots.
#
# Runs the product's uniform-sample FFmpeg command (crates/dupesift-parser/src/fallback/uniform_stream.rs:
# 1 s grid or the budget-derived stride, -skip_frame noref, -threads:v 2, matching color filters,
# autorotation, and hardware frames kept on the GPU until hwdownload when safe) over a shared queue of
# distinct files. -Parallel is the total concurrent FFmpeg count; use the product's ffmpeg_decode_slots
# (cores / 2 in Full, cores / 4 in Balanced idle).
#
# Modes (each round runs every mode once, in rotating order, over the same queue):
#   cpu  every slot decodes in software.
#   cpu-skip-loop-filter  old non-product comparison that adds -skip_loop_filter all in software.
#   hw   every slot decodes with hardware (single-device throughput; failures retry in software).
#   mix  a freed slot goes to hardware only when fewer than -HwSlots hardware jobs run, the next eligible
#        file matches -HwFormats, and at least -HwMinQueue files are still queued; otherwise the slot takes
#        the next file in software. No slot waits idle for hardware. A failed hardware decode retries in
#        software in the same slot, like the product.
# Judge by batch makespan (first start to last finish) and files per second, never by one file's time.
# Run a large queue (tens of files, -Repeat) and a small one (about -Parallel files) to see tail latency.
#
# Device-neutral: -HwAccel/-HwOutputFormat default to the product's choice per OS (d3d11va/d3d11 on Windows,
# vaapi/vaapi on Linux) and can name any FFmpeg hwaccel (cuda, qsv, vulkan, ...). -HwFormats lists
# codec[/pix_fmt] patterns the device is meant to take (e.g. h264, hevc/yuv420p, av1/*); ffprobe classifies
# each file. -HwSlots is the hardware job limit (devices with several decode engines can take more).
# If uniform_stream.rs changes its arguments, change Get-DecodeArgs to match.
#
# CPU seconds on Windows come from QueryProcessCycleTime at the max clock: Process.TotalProcessorTime
# (GetProcessTimes) is tick-sampled and undercounted FFmpeg 2-7x on a 5600G (2026-11-13).
#
# Example (6 slots, CPU 6 vs CPU 5 + hardware 1 for H.264, 3 alternating rounds):
#   powershell -NoProfile -File scripts/measure-decode-throughput.ps1 -Dir data/eval/hd-corpus -Parallel 6 `
#     -Modes cpu,mix -HwFormats h264 -Rounds 3 -Repeat 4 -Out target/decode.csv
#
# -Verify skips the timing and compares, per file, the product's gray output from software and from
# hardware decode frame by frame (framemd5). Mixing is only valid for formats where every frame matches.
# -Budget is the product fallback sample cap. Files longer than the cap use the same strided grid.
#   powershell -NoProfile -File scripts/measure-decode-throughput.ps1 -Dir <videos> -Verify -Out target/verify.csv
param(
    [string[]]$Files,
    [string]$Dir,
    [string]$Device,                # -hwaccel_device: D3D11 adapter index, render node, CUDA index...
    [int]$Parallel = 1,             # total concurrent FFmpeg processes
    [string[]]$Modes = @('cpu', 'hw'),
    [string]$HwAccel,               # default: product choice for this OS
    [string]$HwOutputFormat,        # default: matches -HwAccel for d3d11va/vaapi, else required
    [string[]]$HwFormats = @('*'),  # codec[/pix_fmt] wildcard patterns eligible for hardware in mix mode
    [int]$HwSlots = 1,
    [int]$HwMinQueue = -1,          # mix: queued files needed before a new hardware job; default -Parallel
    [int]$Rounds = 1,
    [int]$Repeat = 1,               # repeat the file list to lengthen the queue
    [int]$Budget = 10000,           # product DEFAULT_FALLBACK_DECODE_BUDGET
    [switch]$Verify,                # compare software and hardware output frame by frame instead of timing
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$onWindows = $env:OS -eq 'Windows_NT'

$ffDir = $env:DUPESIFT_FFMPEG_DIR
if (-not $ffDir) { $ffDir = Join-Path $repo "vendor/ffmpeg/$(if ($onWindows) { 'windows-x86_64' } else { 'linux-x86_64' })" }
$exe = if ($onWindows) { '.exe' } else { '' }
$ffmpeg = Join-Path $ffDir "ffmpeg$exe"
$ffprobe = Join-Path $ffDir "ffprobe$exe"
if (-not (Test-Path $ffmpeg)) { throw "FFmpeg not found: $ffmpeg (set DUPESIFT_FFMPEG_DIR)" }

$split = { param($v) @($v | ForEach-Object { $_ -split ',' } | Where-Object { $_ } | ForEach-Object { $_.Trim() }) }
$Files = & $split $Files; $Modes = & $split $Modes; $HwFormats = & $split $HwFormats   # -File passes a,b as one string
if ($Dir) { $Files = @(Get-ChildItem $Dir -File -Recurse -Include *.mp4, *.mkv, *.mov, *.avi, *.m4v, *.webm | Sort-Object Name | ForEach-Object FullName) }
if (-not $Files) { throw 'no input files (-Files or -Dir)' }
$bad = @($Modes | Where-Object { $_ -notin 'cpu', 'cpu-skip-loop-filter', 'hw', 'mix' }); if ($bad) { throw "unknown mode: $bad" }
if ($Parallel -lt 1 -or $HwSlots -lt 1 -or $Rounds -lt 1 -or $Repeat -lt 1 -or $Budget -lt 1) {
    throw '-Parallel, -HwSlots, -Rounds, -Repeat, -Budget must be >= 1'
}
if ($HwMinQueue -lt 0) { $HwMinQueue = $Parallel }

if (-not $HwAccel) { $HwAccel = if ($onWindows) { 'd3d11va' } else { 'vaapi' } }
if (-not $HwOutputFormat) {
    $HwOutputFormat = @{ d3d11va = 'd3d11'; vaapi = 'vaapi'; cuda = 'cuda'; qsv = 'qsv'; vulkan = 'vulkan'; videotoolbox = 'videotoolbox_vld' }[$HwAccel]
    if (-not $HwOutputFormat) { throw "set -HwOutputFormat for -HwAccel $HwAccel" }
}
if (-not $Device -and -not $onWindows -and $HwAccel -eq 'vaapi' -and (Test-Path /dev/dri/renderD128)) { $Device = '/dev/dri/renderD128' }

if ($onWindows) {
    Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class DecodeCycles {
  [DllImport("kernel32.dll")] public static extern bool QueryProcessCycleTime(IntPtr h, out ulong c);
}
'@
    $ghz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed / 1000
}

# Product decode metadata per file: codec/pix_fmt, display transform, and budget-derived stride.
$format = @{}
foreach ($f in $Files | Select-Object -Unique) {
    $probe = & $ffprobe -v error -hide_banner -select_streams v:0 -show_streams -show_format -of json -- $f
    if ($LASTEXITCODE -ne 0) { throw "ffprobe failed: $f" }
    $info = ($probe | Out-String) | ConvertFrom-Json
    $stream = @($info.streams | Where-Object codec_type -eq 'video' | Select-Object -First 1)[0]
    if (-not $stream) { throw "ffprobe reported no video stream: $f" }
    $durationRaw = if ($stream.duration -ne $null) { $stream.duration } else { $info.format.duration }
    [double]$durationSeconds = 0
    $durationOk = [double]::TryParse(
        "$durationRaw",
        [Globalization.NumberStyles]::Float,
        [Globalization.CultureInfo]::InvariantCulture,
        [ref]$durationSeconds
    )
    if (-not $durationOk -or [double]::IsNaN($durationSeconds) -or [double]::IsInfinity($durationSeconds) -or $durationSeconds -le 0) {
        throw "ffprobe reported no usable duration: $f"
    }
    $durationMs = [int64][math]::Floor(($durationSeconds * 1000) + 0.5)
    $fullGrid = [int64][math]::Ceiling($durationMs / 1000.0)
    $stride = [int64][math]::Max(1, [math]::Ceiling($fullGrid / [double]$Budget))
    $displayTransform = $false
    if ($stream.side_data_list) {
        $displayTransform = @($stream.side_data_list | Where-Object side_data_type -eq 'Display Matrix').Count -gt 0
    }
    if (-not $displayTransform -and $stream.tags -and $stream.tags.rotate -ne $null) {
        $displayTransform = $true
    }
    $format[$f] = [pscustomobject]@{
        Name = "$($stream.codec_name)/$($stream.pix_fmt)"
        DisplayTransform = $displayTransform
        IntervalMs = $stride * 1000
    }
}
function Test-HwFormat([string]$path) {
    $fmt = $format[$path].Name
    foreach ($p in $HwFormats) { if ($fmt -like $(if ($p -match '/') { $p } else { "$p/*" })) { return $true } }
    $false
}

function Get-DecodeArgs([string]$path, [bool]$hw, [bool]$displayTransform, [int64]$intervalMs, [bool]$skipLoopFilter) {
    $a = @('-v', 'info', '-hide_banner', '-nostdin', '-skip_frame', 'noref')
    if ($skipLoopFilter) { $a += @('-skip_loop_filter', 'all') }
    if ($hw) {
        $a += @('-hwaccel', $HwAccel)
        if ($Device) { $a += @('-hwaccel_device', $Device) }
        if (-not $displayTransform) { $a += @('-hwaccel_output_format', $HwOutputFormat) }
    }
    $a += @('-threads:v', '2', '-i', $path, '-map', '0:v:0', '-an', '-vf')
    $download = if ($hw -and -not $displayTransform) { 'hwdownload,format=nv12,' } else { '' }
    $interval = ($intervalMs / 1000.0).ToString('0.000', [Globalization.CultureInfo]::InvariantCulture)
    $a += "setpts=PTS-STARTPTS,select='isnan(prev_selected_t)+gte(t,prev_selected_t+${interval})',${download}showinfo,setparams=color_primaries=unknown:color_trc=unknown,format=gray"
    $a + @('-filter_threads', '1', '-threads:v', '1', '-fps_mode', 'passthrough', '-f', 'rawvideo', '-pix_fmt', 'gray', '-')
}

function Start-Decode([string]$path, [bool]$hw, [bool]$skipLoopFilter = $false) {
    $meta = $format[$path]
    $psi = [Diagnostics.ProcessStartInfo]::new($ffmpeg)
    $psi.Arguments = ((Get-DecodeArgs $path $hw $meta.DisplayTransform $meta.IntervalMs $skipLoopFilter) |
        ForEach-Object { if ($_ -match '[\s'']') { '"' + $_ + '"' } else { $_ } }) -join ' '
    $psi.UseShellExecute = $false; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = [Diagnostics.Process]::Start($psi)
    [pscustomobject]@{
        P = $p; H = $p.Handle; Sw = $sw; Path = $path; Hw = $hw
        Err = $p.StandardError.ReadToEndAsync()
        Copy = $p.StandardOutput.BaseStream.CopyToAsync([IO.Stream]::Null, 1048576)
    }
}

function Complete-Decode($d) {
    $d.Copy.Wait(); $d.P.WaitForExit(); $d.Sw.Stop()
    $stderr = $d.Err.Result
    $cpu = if ($onWindows) {
        [UInt64]$c = 0; [void][DecodeCycles]::QueryProcessCycleTime($d.H, [ref]$c); $c / 1e9 / $ghz
    } else { $d.P.TotalProcessorTime.TotalSeconds }
    [pscustomobject]@{
        exit = $d.P.ExitCode; wall_s = $d.Sw.Elapsed.TotalSeconds; cpu_s = $cpu
        frames = ([regex]::Matches($stderr, 'pts_time:')).Count
        error = (@($stderr -split "`n" | Where-Object { $_ -match '(?i)error|fail' } | Select-Object -First 1) -join '').Trim()
    }
}

# One batch: every queued file decoded once, slots refilled as they free. Returns per-file rows.
function Invoke-Batch([string]$mode, [int]$round, [string[]]$queue) {
    $pending = [Collections.Generic.List[string]]::new([string[]]$queue)
    $running = [Collections.Generic.List[object]]::new()
    $rows = [Collections.Generic.List[object]]::new()
    $batch = [Diagnostics.Stopwatch]::StartNew()
    while ($pending.Count -gt 0 -or $running.Count -gt 0) {
        while ($running.Count -lt $Parallel -and $pending.Count -gt 0) {
            $hwBusy = @($running | Where-Object { $_.Hw }).Count
            $pick = 0; $hw = $false
            if ($mode -eq 'hw') { $hw = $true }
            elseif ($mode -eq 'mix' -and $hwBusy -lt $HwSlots -and $pending.Count -ge $HwMinQueue) {
                for ($i = 0; $i -lt $pending.Count; $i++) { if (Test-HwFormat $pending[$i]) { $pick = $i; $hw = $true; break } }
            }
            $path = $pending[$pick]; $pending.RemoveAt($pick)
            $job = Start-Decode $path $hw ($mode -eq 'cpu-skip-loop-filter')
            $running.Add([pscustomobject]@{ D = $job; Hw = $hw; Path = $path; Start = $batch.Elapsed.TotalSeconds; First = $null })
        }
        $done = @($running | Where-Object { $_.D.P.HasExited })
        if (-not $done) { Start-Sleep -Milliseconds 20; continue }
        foreach ($r in $done) {
            $res = Complete-Decode $r.D
            if ($r.Hw -and $res.exit -ne 0) {
                # product behaviour: hardware failure retries in software in the same slot
                $r.First = $res; $r.Hw = $false; $r.D = Start-Decode $r.Path $false
                continue
            }
            $first = $r.First
            $rows.Add([pscustomobject]@{
                round = $round; mode = $mode; parallel = $Parallel; file = Split-Path $r.Path -Leaf; format = $format[$r.Path].Name
                device = $(if ($first) { 'hw->cpu' } elseif ($r.D.Hw) { 'hw' } else { 'cpu' })
                exit = $res.exit; start_s = [math]::Round($r.Start, 2); end_s = [math]::Round($batch.Elapsed.TotalSeconds, 2)
                wall_s = [math]::Round($res.wall_s + $(if ($first) { $first.wall_s } else { 0 }), 2)
                cpu_s = [math]::Round($res.cpu_s + $(if ($first) { $first.cpu_s } else { 0 }), 2)
                frames = $res.frames; error = $(if ($first) { "hw: $($first.error)" } else { $res.error })
            })
            [void]$running.Remove($r)
        }
    }
    $rows
}

function Get-FrameHashes([string]$path, [bool]$hw) {
    $meta = $format[$path]
    $a = @(Get-DecodeArgs $path $hw $meta.DisplayTransform $meta.IntervalMs $false)
    $a[[array]::IndexOf($a, 'rawvideo')] = 'framemd5'
    $ErrorActionPreference = 'Continue'   # Windows PowerShell turns native stderr into errors under Stop
    $out = & $ffmpeg @a 2>$null
    [pscustomobject]@{ Exit = $LASTEXITCODE; Hashes = @($out | Where-Object { $_ -and $_ -notmatch '^#' } | ForEach-Object { ($_ -split ',')[-1].Trim() }) }
}

if ($Verify) {
    $rows = foreach ($f in $Files | Select-Object -Unique) {
        $sw = Get-FrameHashes $f $false
        $hwr = Get-FrameHashes $f $true
        $same = 0
        for ($i = 0; $i -lt [math]::Min($sw.Hashes.Count, $hwr.Hashes.Count); $i++) { if ($sw.Hashes[$i] -eq $hwr.Hashes[$i]) { $same++ } }
        $verdict = if ($hwr.Exit -ne 0) { 'hw-failed' } elseif ($sw.Exit -ne 0) { 'cpu-failed' }
        elseif ($sw.Hashes.Count -ne $hwr.Hashes.Count) { 'frame-count' } elseif ($same -eq $sw.Hashes.Count) { 'identical' } else { 'differs' }
        [pscustomobject]@{
            file = Split-Path $f -Leaf; format = $format[$f].Name; hwaccel = $HwAccel; device = $Device
            frames_cpu = $sw.Hashes.Count; frames_hw = $hwr.Hashes.Count; frames_equal = $same; verdict = $verdict
        }
    }
    $rows | Export-Csv -NoTypeInformation -Encoding UTF8 $Out
    $rows | Group-Object format | ForEach-Object {
        [pscustomobject]@{
            format = $_.Name; files = $_.Count
            identical = @($_.Group | Where-Object verdict -eq 'identical').Count
            differs = @($_.Group | Where-Object verdict -ne 'identical').Count
            mixable = $(if (@($_.Group | Where-Object verdict -ne 'identical').Count -eq 0) { 'yes' } else { 'no' })
        }
    } | Format-Table -AutoSize | Out-String -Width 200
    return
}

$queue = @(1..$Repeat | ForEach-Object { $Files })
$Files | Select-Object -Unique | ForEach-Object { $null = [IO.File]::ReadAllBytes($_) }   # warm the file cache for every mode
$all = foreach ($round in 1..$Rounds) {
    $shift = ($round - 1) % $Modes.Count
    $order = @($Modes[$shift..($Modes.Count - 1)]) + @(if ($shift) { $Modes[0..($shift - 1)] })
    foreach ($mode in $order) { Invoke-Batch $mode $round $queue }
}
$all | Export-Csv -NoTypeInformation -Encoding UTF8 $Out

$all | Group-Object round, mode | ForEach-Object {
    $g = $_.Group; $span = ($g | Measure-Object end_s -Maximum).Maximum
    [pscustomobject]@{
        round = $g[0].round; mode = $g[0].mode; parallel = $Parallel; files = $g.Count
        makespan_s = $span; files_per_s = $(if ($span -gt 0) { [math]::Round(@($g | Where-Object exit -eq 0).Count / $span, 3) } else { 0 })
        cpu_s_total = [math]::Round(($g | Measure-Object cpu_s -Sum).Sum, 1)
        hw_files = @($g | Where-Object device -eq 'hw').Count; hw_retried = @($g | Where-Object device -eq 'hw->cpu').Count
        failed = @($g | Where-Object exit -ne 0).Count
    }
} | Format-Table -AutoSize | Out-String -Width 200
# Sample-count drift between modes for the same file means the modes are not decoding the same stream.
$drift = $all | Where-Object exit -eq 0 | Group-Object file | Where-Object { @($_.Group.frames | Select-Object -Unique).Count -gt 1 }
if ($drift) { "frame-count mismatch: $(@($drift.Name) -join ', ')" }
