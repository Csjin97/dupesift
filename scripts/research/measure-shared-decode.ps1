# P1 shared-decode parity and timing probe.
# Timing uses framehash sinks; a separate pass writes raw frames only for byte comparisons.
[CmdletBinding()]
param(
    [string[]]$Files,
    [string]$FileList,
    [string]$Ffmpeg,
    [string]$Ffprobe,
    [Parameter(Mandatory)][string]$OutCsv,
    # Work drive under this checkout (AGENTS.md: no C: temp); override for a faster scratch disk.
    [string]$ScratchRoot = (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'test-results\_tmp\shared-decode-p1'),
    [int]$Rounds = 3,
    [int]$InputSize = 320,
    [int]$Cap = 10000,
    [string[]]$AudioFiles,
    [string]$AudioFileList,
    [string[]]$EmbeddingFiles,
    [string]$EmbeddingFileList,
    [string]$Onnx = '',
    [int]$EmbeddingFrameSamples = 8,
    [switch]$KeepLogs
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$onWindows = $env:OS -eq 'Windows_NT'
if (-not $onWindows) {
    throw 'P1 read-byte, CPU-cycle, and peak-memory accounting currently require Windows.'
}
if ($FileList) {
    $Files += Get-Content -LiteralPath $FileList | Where-Object { $_.Trim() } | ForEach-Object { $_.Trim() }
}
if ($AudioFileList) {
    $AudioFiles += Get-Content -LiteralPath $AudioFileList | Where-Object { $_.Trim() } | ForEach-Object { $_.Trim() }
}
if ($EmbeddingFileList) {
    $EmbeddingFiles += Get-Content -LiteralPath $EmbeddingFileList | Where-Object { $_.Trim() } | ForEach-Object { $_.Trim() }
}
$Files = @($Files | Where-Object { $_ })
if ($Files.Count -eq 0) {
    throw 'Pass -Files or -FileList'
}
if ($Rounds -le 0 -or $InputSize -le 0 -or $Cap -le 0) {
    throw 'Rounds, InputSize, and Cap must be positive.'
}

if (-not $Ffmpeg) {
    $ffDir = $env:DUPESIFT_FFMPEG_DIR
    if (-not $ffDir) { $ffDir = Join-Path $repo 'vendor\ffmpeg\windows-x86_64' }
    $Ffmpeg = Join-Path $ffDir 'ffmpeg.exe'
}
if (-not $Ffprobe) {
    $Ffprobe = Join-Path (Split-Path -Parent $Ffmpeg) 'ffprobe.exe'
}
foreach ($binary in @($Ffmpeg, $Ffprobe)) {
    if (-not (Test-Path -LiteralPath $binary)) { throw "Required binary not found: $binary" }
}
$analyzer = Join-Path $PSScriptRoot 'analyze_shared_decode.py'
if (-not (Test-Path -LiteralPath $analyzer)) { throw "Analyzer not found: $analyzer" }

[Diagnostics.Process]::GetCurrentProcess().PriorityClass = [Diagnostics.ProcessPriorityClass]::BelowNormal
if (-not ('SharedDecodeNative' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class SharedDecodeNative {
    [StructLayout(LayoutKind.Sequential)]
    public struct IO_COUNTERS {
        public ulong ReadOperationCount;
        public ulong WriteOperationCount;
        public ulong OtherOperationCount;
        public ulong ReadTransferCount;
        public ulong WriteTransferCount;
        public ulong OtherTransferCount;
    }

    [DllImport("kernel32.dll")]
    public static extern bool QueryProcessCycleTime(IntPtr handle, out ulong cycles);

    [DllImport("kernel32.dll")]
    public static extern bool GetProcessIoCounters(IntPtr handle, out IO_COUNTERS counters);
}
'@
}
$clockGhz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed / 1000.0

function Quote-Arg([string]$arg) {
    if ($arg -match '[\s''"]') { return '"' + $arg.Replace('"', '\"') + '"' }
    return $arg
}

function Get-Metadata([string]$path) {
    $json = & $Ffprobe `
        -v error `
        -select_streams v:0 `
        -show_entries 'stream=width,height:stream=codec_name:stream=duration:format=duration' `
        -of json `
        $path
    if ($LASTEXITCODE -ne 0) { throw "ffprobe failed for $path" }
    $probe = $json | ConvertFrom-Json
    $stream = $probe.streams | Select-Object -First 1
    if (-not $stream -or -not $stream.width -or -not $stream.height) {
        throw "ffprobe did not report video dimensions for $path"
    }
    $durationText = if ($stream.duration -and $stream.duration -ne 'N/A') {
        $stream.duration
    } else {
        $probe.format.duration
    }
    $duration = [double]::Parse(
        [string]$durationText,
        [Globalization.CultureInfo]::InvariantCulture
    )
    $durationMs = [int64][math]::Ceiling($duration * 1000.0)
    $full = [int64][math]::Ceiling($durationMs / 1000.0)
    $stride = if ($full -le $Cap) { 1 } else { [int64][math]::Ceiling($full / [double]$Cap) }
    $audioJson = & $Ffprobe -v error -select_streams a:0 -show_entries stream=index -of csv=p=0 $path
    if ($LASTEXITCODE -ne 0) { throw "ffprobe audio probe failed for $path" }
    [pscustomobject]@{
        Width = [int]$stream.width
        Height = [int]$stream.height
        Codec = [string]$stream.codec_name
        DurationMs = $durationMs
        IntervalMs = $stride * 1000
        HasAudio = -not [string]::IsNullOrWhiteSpace(($audioJson -join ''))
    }
}

function Format-Seconds([int64]$milliseconds) {
    '{0}.{1:D3}' -f [math]::Floor($milliseconds / 1000), ($milliseconds % 1000)
}

function Output-Args([string]$pixelFormat, [string]$target, [bool]$raw) {
    if ($raw) {
        return @('-c:v', 'rawvideo', '-pix_fmt', $pixelFormat, '-f', 'rawvideo', $target)
    }
    return @(
        '-c:v', 'rawvideo',
        '-pix_fmt', $pixelFormat,
        '-f', 'framehash',
        '-hash', 'sha256',
        $target
    )
}

function Gray-Args([string]$path, [int64]$intervalMs, [string]$target, [bool]$raw) {
    $interval = Format-Seconds $intervalMs
    @(
        '-v', 'info', '-hide_banner', '-nostdin',
        '-skip_frame', 'noref', '-skip_loop_filter', 'all',
        '-threads:v', '2', '-i', $path,
        '-map', '0:v:0', '-an', '-vf',
        "select='isnan(prev_selected_t)+gte(t,prev_selected_t+$interval)',showinfo,setparams=color_primaries=unknown:color_trc=unknown,format=gray",
        '-filter_threads', '1', '-threads:v', '1',
        '-fps_mode', 'passthrough'
    ) + (Output-Args 'gray' $target $raw)
}

function Rgb-Args([string]$path, [string]$target, [bool]$raw, [bool]$withAudio) {
    $prefix = if ($withAudio) {
        @('-nostdin', '-hide_banner', '-nostats', '-loglevel', 'level+info', '-copyts', '-start_at_zero')
    } else {
        @('-v', 'error', '-hide_banner', '-nostdin')
    }
    $args = $prefix + @(
        '-threads:v', '2', '-i', $path,
        '-map', '0:v:0', '-an', '-sn', '-dn', '-vf',
        "fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=${InputSize}:${InputSize}"
    ) + (Output-Args 'rgb24' $target $raw)
    if ($withAudio) {
        $args = $args + (Audio-Output-Args)
    }
    return $args
}

function Split-Filter([int64]$intervalMs, [bool]$noref, [bool]$derivedRgb) {
    $interval = Format-Seconds $intervalMs
    $color = 'setparams=color_primaries=unknown:color_trc=unknown'
    if ($derivedRgb) {
        return @(
            "[0:v:0]fps=1,$color,scale=${InputSize}:${InputSize},format=rgb24,split=2[rgbout][grayin];",
            '[grayin]format=gray[grayout]'
        ) -join ''
    }
    return @(
        '[0:v:0]split=2[grayin][rgbin];',
        "[grayin]select='isnan(prev_selected_t)+gte(t,prev_selected_t+$interval)',",
        "showinfo,$color,format=gray[grayout];",
        "[rgbin]fps=1,$color,scale=${InputSize}:${InputSize}[rgbout]"
    ) -join ''
}

function Split-Args(
    [string]$path,
    [int64]$intervalMs,
    [string]$grayTarget,
    [string]$rgbTarget,
    [bool]$raw,
    [string]$variant,
    [bool]$withAudio
) {
    $noref = $variant -eq 'split-noref'
    $derived = $variant -eq 'rgb-derived'
    $prefix = if ($withAudio) {
        @('-nostdin', '-hide_banner', '-nostats', '-loglevel', 'level+info', '-copyts', '-start_at_zero')
    } else {
        @('-v', 'info', '-hide_banner', '-nostdin')
    }
    $skip = if ($noref) { @('-skip_frame', 'noref', '-skip_loop_filter', 'all') } else { @() }
    $args = $prefix + $skip + @(
        '-threads:v', '2', '-i', $path,
        '-filter_complex', (Split-Filter $intervalMs $noref $derived),
        '-filter_threads', '1',
        '-map', '[grayout]', '-an', '-threads:v', '1', '-fps_mode', 'passthrough'
    ) + (Output-Args 'gray' $grayTarget $raw) + @(
        '-map', '[rgbout]', '-an', '-sn', '-dn', '-threads:v', '1'
    ) + (Output-Args 'rgb24' $rgbTarget $raw)
    if ($withAudio) {
        $args = $args + (Audio-Output-Args)
    }
    return $args
}

function Audio-Output-Args {
    @(
        '-map', '0:a:0', '-vn', '-sn', '-dn', '-ac', '1', '-ar', '11025',
        '-af', 'aresample=11025:first_pts=0,silencedetect=noise=-50dB:d=0.1,asetnsamples=n=11025:p=0,ashowinfo',
        '-t', '7201', '-progress', 'pipe:2', '-f', 'chromaprint',
        '-algorithm', '1', '-fp_format', 'raw'
    ) + $script:audioTarget
}

function Source-Map-Args([string]$path, [string]$target, [bool]$noref) {
    $skip = if ($noref) { @('-skip_frame', 'noref', '-skip_loop_filter', 'all') } else { @() }
    @('-v', 'error', '-hide_banner', '-nostdin') + $skip + @(
        '-threads:v', '2', '-i', $path,
        '-map', '0:v:0', '-an', '-vf',
        "setparams=color_primaries=unknown:color_trc=unknown,scale=${InputSize}:${InputSize}",
        '-fps_mode', 'passthrough'
    ) + (Output-Args 'rgb24' $target $false)
}

function Invoke-Ffmpeg([string[]]$arguments, [string]$stderrPath, [string]$label) {
    $psi = [Diagnostics.ProcessStartInfo]::new($Ffmpeg)
    $psi.Arguments = ($arguments | ForEach-Object { Quote-Arg $_ }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardError = $true
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($psi)
    try {
        $process.PriorityClass = [Diagnostics.ProcessPriorityClass]::BelowNormal
    } catch {}
    $handle = $process.Handle
    $stderrTask = $process.StandardError.ReadToEndAsync()
    $peakWorkingSet = [uint64]0
    while (-not $process.HasExited) {
        $process.Refresh()
        $peakWorkingSet = [math]::Max($peakWorkingSet, [uint64]$process.WorkingSet64)
        Start-Sleep -Milliseconds 10
    }
    $process.Refresh()
    $peakWorkingSet = [math]::Max($peakWorkingSet, [uint64]$process.WorkingSet64)
    $process.WaitForExit()
    $sw.Stop()
    $stderr = $stderrTask.GetAwaiter().GetResult()
    [IO.File]::WriteAllText($stderrPath, $stderr)
    $cycles = [uint64]0
    [void][SharedDecodeNative]::QueryProcessCycleTime($handle, [ref]$cycles)
    $io = New-Object SharedDecodeNative+IO_COUNTERS
    [void][SharedDecodeNative]::GetProcessIoCounters($handle, [ref]$io)
    $exitCode = $process.ExitCode
    $process.Dispose()
    if ($exitCode -ne 0) {
        throw "$label FFmpeg failed with exit $exitCode; stderr: $stderrPath"
    }
    [pscustomobject]@{
        WallSeconds = $sw.Elapsed.TotalSeconds
        CpuSeconds = $cycles / 1e9 / $clockGhz
        CpuCycles = $cycles
        PeakWorkingSetBytes = $peakWorkingSet
        ReadBytes = $io.ReadTransferCount
        WriteBytes = $io.WriteTransferCount
    }
}

function Hash-Count([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return 0 }
    return @(Get-Content -LiteralPath $path | Where-Object {
        $_ -and -not $_.StartsWith('#')
    }).Count
}

function File-Sha256([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return $null }
    return (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Sum-Metrics([object[]]$metrics) {
    [pscustomobject]@{
        WallSeconds = ($metrics | Measure-Object WallSeconds -Sum).Sum
        CpuSeconds = ($metrics | Measure-Object CpuSeconds -Sum).Sum
        CpuCycles = ($metrics | Measure-Object CpuCycles -Sum).Sum
        PeakWorkingSetBytes = ($metrics | Measure-Object PeakWorkingSetBytes -Maximum).Maximum
        ReadBytes = ($metrics | Measure-Object ReadBytes -Sum).Sum
        WriteBytes = ($metrics | Measure-Object WriteBytes -Sum).Sum
    }
}

function Add-Row(
    [Collections.Generic.List[object]]$rows,
    [string]$file,
    [object]$metadata,
    [int]$round,
    [string]$mode,
    [object]$metric,
    [int]$grayFrames,
    [int]$rgbFrames,
    [string]$graySha,
    [string]$rgbSha,
    [object]$analysis,
    [string]$audioSha,
    [string]$audioParity
) {
    $rows.Add([pscustomobject]@{
        file = [IO.Path]::GetFileName($file)
        path = $file
        codec = $metadata.Codec
        width = $metadata.Width
        height = $metadata.Height
        duration_ms = $metadata.DurationMs
        round = $round
        mode = $mode
        wall_s = [math]::Round($metric.WallSeconds, 6)
        cpu_s = [math]::Round($metric.CpuSeconds, 6)
        cpu_cycles = $metric.CpuCycles
        peak_working_set_bytes = $metric.PeakWorkingSetBytes
        read_bytes = $metric.ReadBytes
        write_bytes = $metric.WriteBytes
        gray_frames = $grayFrames
        rgb_frames = $rgbFrames
        gray_sha256 = $graySha
        rgb_sha256 = $rgbSha
        gray_byte_parity = if ($analysis) { $analysis.gray.byte_identical } else { $mode -in @('baseline','two-decoders-shared-read-oracle') }
        rgb_byte_parity = if ($analysis) { $analysis.rgb.byte_identical } else { $mode -in @('baseline','two-decoders-shared-read-oracle') }
        gray_mismatched_frames = if ($analysis) { $analysis.gray.mismatched_frames } else { $null }
        rgb_mismatched_frames = if ($analysis) { $analysis.rgb.mismatched_frames } else { $null }
        gray_max_abs_diff = if ($analysis) { $analysis.gray.max_abs_diff } else { $null }
        rgb_max_abs_diff = if ($analysis) { $analysis.rgb.max_abs_diff } else { $null }
        phash_global_parity = if ($analysis -and $analysis.PSObject.Properties['phash']) { $analysis.phash.global_byte_identical } else { $null }
        phash_mismatched_frames = if ($analysis -and $analysis.PSObject.Properties['phash']) { $analysis.phash.mismatched_frames } else { $null }
        phash_max_hamming = if ($analysis -and $analysis.PSObject.Properties['phash']) { $analysis.phash.max_hamming_distance } else { $null }
        gray_base_dimensions = "$($metadata.Width)x$($metadata.Height)"
        gray_candidate_dimensions = if ($mode -eq 'rgb-derived') { "${InputSize}x${InputSize}" } else { "$($metadata.Width)x$($metadata.Height)" }
        rgb_timestamp_shift = if ($analysis -and $analysis.PSObject.Properties['rgb_timestamp_shift']) {
            ($analysis.rgb_timestamp_shift | ConvertTo-Json -Compress)
        } else { $null }
        embedding_cosine = if ($analysis -and $analysis.PSObject.Properties['embedding_cosine']) {
            ($analysis.embedding_cosine | ConvertTo-Json -Compress)
        } else { $null }
        audio_sha256 = $audioSha
        audio_parity = $audioParity
    })
}

$outDir = Split-Path -Parent $OutCsv
if ($outDir -and -not (Test-Path -LiteralPath $outDir)) {
    New-Item -ItemType Directory -Force $outDir | Out-Null
}
New-Item -ItemType Directory -Force $ScratchRoot | Out-Null
$scratch = Join-Path $ScratchRoot ('run-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $scratch | Out-Null
$rows = [Collections.Generic.List[object]]::new()
$audioSet = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($item in $AudioFiles) { [void]$audioSet.Add([IO.Path]::GetFullPath($item)) }
$embeddingSet = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($item in $EmbeddingFiles) { [void]$embeddingSet.Add([IO.Path]::GetFullPath($item)) }

try {
    foreach ($file in $Files) {
        $path = [IO.Path]::GetFullPath($file)
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Input file not found: $path" }
        $metadata = Get-Metadata $path
        $prefix = [guid]::NewGuid().ToString('N')
        $baseGrayRaw = Join-Path $scratch "$prefix-base-gray.raw"
        $baseRgbRaw = Join-Path $scratch "$prefix-base-rgb.raw"
        $fileSource = Join-Path $scratch "$prefix-source"
        New-Item -ItemType Directory -Force $fileSource | Out-Null
        $baselineMetric = $null

        for ($round = 1; $round -le $Rounds; $round++) {
            $baseGrayHash = Join-Path $scratch "$prefix-r$round-base-gray.framehash"
            $baseRgbHash = Join-Path $scratch "$prefix-r$round-base-rgb.framehash"
            $grayLog = Join-Path $fileSource "r$round-base-gray.stderr"
            $rgbLog = Join-Path $fileSource "r$round-base-rgb.stderr"
            $gm = Invoke-Ffmpeg (Gray-Args $path $metadata.IntervalMs $baseGrayHash $false) $grayLog 'baseline gray'
            $rm = Invoke-Ffmpeg (Rgb-Args $path $baseRgbHash $false $false) $rgbLog 'baseline RGB'
            $baselineMetric = Sum-Metrics @($gm, $rm)
            Add-Row $rows $path $metadata $round 'baseline' $baselineMetric `
                (Hash-Count $baseGrayHash) (Hash-Count $baseRgbHash) `
                (File-Sha256 $baseGrayHash) (File-Sha256 $baseRgbHash) $null $null $null
            if ($round -eq 1) {
                Add-Row $rows $path $metadata $round 'two-decoders-shared-read-oracle' $baselineMetric `
                    (Hash-Count $baseGrayHash) (Hash-Count $baseRgbHash) `
                    (File-Sha256 $baseGrayHash) (File-Sha256 $baseRgbHash) $null $null $null
            }
        }

        [void](Invoke-Ffmpeg `
            (Gray-Args $path $metadata.IntervalMs $baseGrayRaw $true) `
            (Join-Path $fileSource 'parity-base-gray.stderr') `
            'parity baseline gray')
        [void](Invoke-Ffmpeg `
            (Rgb-Args $path $baseRgbRaw $true $false) `
            (Join-Path $fileSource 'parity-base-rgb.stderr') `
            'parity baseline RGB')

        $variants = @('split-full', 'split-noref', 'rgb-derived')
        foreach ($variant in $variants) {
            $sourceFullHash = $null
            $sourceNorefHash = $null
            $parityAnalysis = $null
            for ($round = 1; $round -le $Rounds; $round++) {
                $variantGrayHash = Join-Path $scratch "$prefix-r$round-$variant-gray.framehash"
                $variantRgbHash = Join-Path $scratch "$prefix-r$round-$variant-rgb.framehash"
                $log = Join-Path $fileSource "r$round-$variant.stderr"
                $metric = Invoke-Ffmpeg `
                    (Split-Args $path $metadata.IntervalMs $variantGrayHash $variantRgbHash $false $variant $false) `
                    $log `
                    $variant
                if ($round -eq 1) {
                    $candidateGrayRaw = Join-Path $scratch "$prefix-$variant-gray.raw"
                    $candidateRgbRaw = Join-Path $scratch "$prefix-$variant-rgb.raw"
                    [void](Invoke-Ffmpeg `
                        (Split-Args $path $metadata.IntervalMs $candidateGrayRaw $candidateRgbRaw $true $variant $false) `
                        (Join-Path $fileSource "parity-$variant.stderr") `
                        "parity $variant")
                    $analyzerArgs = @(
                        $analyzer,
                        '--base-gray', $baseGrayRaw,
                        '--candidate-gray', $candidateGrayRaw,
                        '--base-rgb', $baseRgbRaw,
                        '--candidate-rgb', $candidateRgbRaw,
                        '--gray-width', $metadata.Width,
                        '--gray-height', $metadata.Height,
                        '--candidate-gray-width', $(if ($variant -eq 'rgb-derived') { $InputSize } else { $metadata.Width }),
                        '--candidate-gray-height', $(if ($variant -eq 'rgb-derived') { $InputSize } else { $metadata.Height }),
                        '--input-size', $InputSize,
                        '--repo', $repo
                    )
                    if ($variant -eq 'split-noref') {
                        $sourceFullHash = Join-Path $scratch "$prefix-source-full.framehash"
                        $sourceNorefHash = Join-Path $scratch "$prefix-source-noref.framehash"
                        [void](Invoke-Ffmpeg `
                            (Source-Map-Args $path $sourceFullHash $false) `
                            (Join-Path $fileSource 'source-full.stderr') `
                            'source full map')
                        [void](Invoke-Ffmpeg `
                            (Source-Map-Args $path $sourceNorefHash $true) `
                            (Join-Path $fileSource 'source-noref.stderr') `
                            'source noref map')
                        $analyzerArgs += @(
                            '--base-rgb-hash', $baseRgbHash,
                            '--candidate-rgb-hash', $variantRgbHash,
                            '--base-source-hash', $sourceFullHash,
                            '--candidate-source-hash', $sourceNorefHash
                        )
                        if ($embeddingSet.Contains($path)) {
                            if (-not (Test-Path -LiteralPath $Onnx)) { throw "ONNX model not found: $Onnx" }
                            $analyzerArgs += @(
                                '--onnx', (Resolve-Path $Onnx).Path,
                                '--embed-max-frames', $EmbeddingFrameSamples
                            )
                        }
                    }
                    $analysisText = & python @analyzerArgs
                    if ($LASTEXITCODE -ne 0) { throw "Parity analyzer failed for $path ($variant)" }
                    $parityAnalysis = $analysisText | ConvertFrom-Json
                    Remove-Item -LiteralPath $candidateGrayRaw,$candidateRgbRaw -Force
                }
                Add-Row $rows $path $metadata $round $variant $metric `
                    (Hash-Count $variantGrayHash) (Hash-Count $variantRgbHash) `
                    (File-Sha256 $variantGrayHash) (File-Sha256 $variantRgbHash) $parityAnalysis $null $null
            }
        }

        if ($audioSet.Contains($path) -and $metadata.HasAudio) {
            foreach ($variant in @('baseline', 'split-full')) {
                $audioHash = Join-Path $scratch "$prefix-audio-$variant.framehash"
                $script:audioTarget = Join-Path $scratch "$prefix-audio-$variant.raw"
                $args = if ($variant -eq 'baseline') {
                    Rgb-Args $path $audioHash $false $true
                } else {
                    $grayHash = Join-Path $scratch "$prefix-audio-$variant-gray.framehash"
                    Split-Args $path $metadata.IntervalMs $grayHash $audioHash $false 'split-full' $true
                }
                $metric = Invoke-Ffmpeg $args (Join-Path $fileSource "audio-$variant.stderr") "audio $variant"
                $audioParity = $null
                if ($variant -eq 'split-full') {
                    $baselineAudio = Join-Path $scratch "$prefix-audio-baseline.raw"
                    $audioParity = if (
                        (Test-Path -LiteralPath $baselineAudio) -and
                        ((File-Sha256 $baselineAudio) -eq (File-Sha256 $script:audioTarget))
                    ) { 'true' } else { 'false' }
                }
                Add-Row $rows $path $metadata 1 "audio-$variant" $metric `
                    $(if ($variant -eq 'baseline') { 0 } else { Hash-Count $grayHash }) `
                    (Hash-Count $audioHash) $null (File-Sha256 $audioHash) $null `
                    (File-Sha256 $script:audioTarget) $audioParity
            }
        }
        Remove-Item -LiteralPath $baseGrayRaw,$baseRgbRaw -Force
        if (-not $KeepLogs) { Remove-Item -LiteralPath $fileSource -Recurse -Force }
    }

    $rows | Export-Csv -LiteralPath $OutCsv -NoTypeInformation -Encoding UTF8
    $summary = [pscustomobject]@{
        files = $Files.Count
        rounds = $Rounds
        rows = $rows.Count
        ffmpeg = $Ffmpeg
        corpus_bytes = ($Files | ForEach-Object { (Get-Item -LiteralPath $_).Length } | Measure-Object -Sum).Sum
        output_csv = $OutCsv
    }
    $summaryPath = [IO.Path]::ChangeExtension($OutCsv, '.summary.json')
    $summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $summaryPath -Encoding UTF8
    Write-Host "Wrote $($rows.Count) rows to $OutCsv and $summaryPath"
} finally {
    if (-not $KeepLogs -and (Test-Path -LiteralPath $scratch)) {
        Remove-Item -LiteralPath $scratch -Recurse -Force
    }
}
