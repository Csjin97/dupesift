# Synthesize a deterministic hard-negative + positive-control evaluation corpus from
# open-source Blender videos under data/eval/sources using FFmpeg only (no downloads,
# no real user paths). Outputs videos + manifest.tsv compatible with dupesift-membench eval.
[CmdletBinding()]
param(
    [string]$SourcesDir = '',
    [string]$OutDir = '',
    [string]$FfmpegExe = '',
    [int]$Threads = 2,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

if (-not $SourcesDir) {
    $SourcesDir = Join-Path $repoRoot 'data\eval\sources'
}
if (-not $OutDir) {
    $OutDir = Join-Path $repoRoot 'data\eval\corpus_p3_2_hard_neg'
}
if (-not $FfmpegExe) {
    $candidates = @()
    if ($env:DUPESIFT_GEN_FFMPEG_DIR) {
        $candidates += (Join-Path $env:DUPESIFT_GEN_FFMPEG_DIR 'ffmpeg.exe')
        $candidates += (Join-Path $env:DUPESIFT_GEN_FFMPEG_DIR 'ffmpeg')
    }
    $candidates += @(
        (Join-Path $repoRoot 'data\eval\ffmpeg\ffmpeg.exe'),
        (Join-Path $repoRoot 'vendor\ffmpeg\windows-x86_64\ffmpeg.exe')
    )
    foreach ($cand in $candidates) {
        if ($cand -and (Test-Path -LiteralPath $cand)) {
            $FfmpegExe = $cand
            break
        }
    }
}
if (-not $FfmpegExe -or -not (Test-Path -LiteralPath $FfmpegExe)) {
    throw "FFmpeg binary not found. Pass -FfmpegExe or set DUPESIFT_GEN_FFMPEG_DIR."
}
if (-not (Test-Path -LiteralPath $SourcesDir)) {
    throw "Sources directory not found: $SourcesDir"
}

$srcBbb = Join-Path $SourcesDir 'BigBuckBunny_640x360.m4v'
$srcCam = Join-Path $SourcesDir 'caminandes_gran_dillama.mp4'
$srcEd  = Join-Path $SourcesDir 'ED_1024.avi'
$srcTos = Join-Path $SourcesDir 'tears_of_steel_720p.mov'

foreach ($s in @($srcBbb, $srcCam, $srcEd, $srcTos)) {
    if (-not (Test-Path -LiteralPath $s)) {
        throw "Required open-source video missing: $s"
    }
}

$OutDir = [IO.Path]::GetFullPath($OutDir)
if (Test-Path -LiteralPath $OutDir) {
    if (-not $Force) {
        throw "Output directory already exists: $OutDir (pass -Force to rebuild)"
    }
    Remove-Item -LiteralPath $OutDir -Recurse -Force
}
New-Item -ItemType Directory -Force $OutDir | Out-Null
$tmpDir = Join-Path $OutDir '_tmp'
New-Item -ItemType Directory -Force $tmpDir | Out-Null

$sw = [Diagnostics.Stopwatch]::StartNew()
$manifestRows = New-Object System.Collections.Generic.List[string]

function Invoke-Ffmpeg {
    param([string[]]$ArgsList)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FfmpegExe
    $psi.UseShellExecute = $false
    $psi.RedirectStandardError = $true
    $psi.RedirectStandardOutput = $true
    $psi.CreateNoWindow = $true
    # Isolate temp directory to the output drive (never C: temp).
    $psi.EnvironmentVariables['TMP'] = $tmpDir
    $psi.EnvironmentVariables['TEMP'] = $tmpDir
    $quoted = foreach ($a in $ArgsList) {
        if ($a -match '[\s"]') { '"' + ($a -replace '"', '\"') + '"' } else { $a }
    }
    $psi.Arguments = ($quoted -join ' ')
    $proc = [System.Diagnostics.Process]::Start($psi)
    try {
        $proc.PriorityClass = [System.Diagnostics.ProcessPriorityClass]::BelowNormal
    } catch { }
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    if ($proc.ExitCode -ne 0) {
        throw "FFmpeg failed (exit $($proc.ExitCode)): $($psi.Arguments)`n$stderr"
    }
}

function Add-Manifest {
    param(
        [string]$File,
        [string]$ItemType,
        [string]$SourceId,
        [string]$HardFlag,
        [string]$Segments
    )
    $manifestRows.Add("$File`t$ItemType`t$SourceId`t$HardFlag`t$Segments")
}

$encArgs = @('-c:v', 'libx264', '-preset', 'veryfast', '-crf', '28', '-pix_fmt', 'yuv420p', '-r', '24', '-g', '48', '-an', '-threads', "$Threads", '-movflags', '+faststart')

try {
    # 0. Shared static assets (kept in _tmp and cleaned up after generation).
    $backdropImg = Join-Path $tmpDir 'studio_backdrop.png'
    Invoke-Ffmpeg @('-y', '-v', 'error', '-ss', '120', '-i', $srcEd, '-frames:v', '1', '-vf', 'scale=640:360:flags=bicubic', $backdropImg)

    $introClip = Join-Path $tmpDir 'shared_intro.mp4'
    $outroClip = Join-Path $tmpDir 'shared_outro.mp4'
    Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', '30', '-t', '12', '-i', $srcBbb, '-vf', 'scale=640:360:flags=bicubic,fps=24') + $encArgs + @($introClip))
    Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', '500', '-t', '12', '-i', $srcBbb, '-vf', 'scale=640:360:flags=bicubic,fps=24') + $encArgs + @($outroClip))

    # 1. Group 1: same_background_neg (6 distinct PiP bodies on identical static backdrop + 2 bridges + 2 true copies of bg_a1)
    $bgSpecs = @(
        @{ Name = 'bg_a1.mp4'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 60;  Len = 45 },
        @{ Name = 'bg_a2.mp4'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 180; Len = 45 },
        @{ Name = 'bg_b1.mp4'; Src = $srcCam; SrcId = 'caminandes_gran_dillama'; Start = 10; Len = 45 },
        @{ Name = 'bg_b2.mp4'; Src = $srcCam; SrcId = 'caminandes_gran_dillama'; Start = 60; Len = 45 },
        @{ Name = 'bg_c1.mp4'; Src = $srcEd;  SrcId = 'ED_1024'; Start = 200; Len = 45 },
        @{ Name = 'bg_d1.mp4'; Src = $srcTos; SrcId = 'tears_of_steel_720p'; Start = 120; Len = 45 }
    )
    foreach ($sp in $bgSpecs) {
        $outPath = Join-Path $OutDir $sp.Name
        $filter = "[0:v]scale=640:360,setsar=1[bg];[1:v]scale=220:124:flags=bicubic,setsar=1,fps=24[pip];[bg][pip]overlay=210:118:shortest=1"
        Invoke-Ffmpeg (@('-y', '-v', 'error', '-loop', '1', '-t', "$($sp.Len)", '-i', $backdropImg, '-ss', "$($sp.Start)", '-t', "$($sp.Len)", '-i', $sp.Src, '-filter_complex', $filter) + $encArgs + @($outPath))
        $stMs = $sp.Start * 1000
        $enMs = ($sp.Start + $sp.Len) * 1000
        Add-Manifest $sp.Name 'same_background_neg' $sp.SrcId '-' "$($sp.SrcId):$stMs-$enMs"
    }

    # True duplicate clique on bg_a1 (reencode + 10% crop) to catch Dennis-Jennings-style bridge contamination.
    $bgA1Path = Join-Path $OutDir 'bg_a1.mp4'
    Invoke-Ffmpeg (@('-y', '-v', 'error', '-i', $bgA1Path, '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '31', '-pix_fmt', 'yuv420p', '-r', '24', '-g', '48', '-an', '-threads', "$Threads", '-movflags', '+faststart', (Join-Path $OutDir 'bg_a1_dup_reencode.mp4')))
    Add-Manifest 'bg_a1_dup_reencode.mp4' 'reencode' 'BigBuckBunny_640x360' '-' 'BigBuckBunny_640x360:60000-105000'

    Invoke-Ffmpeg (@('-y', '-v', 'error', '-i', $bgA1Path, '-vf', 'crop=iw*0.9:ih*0.9,scale=640:360:flags=bicubic') + $encArgs + @((Join-Path $OutDir 'bg_a1_dup_crop10.mp4')))
    Add-Manifest 'bg_a1_dup_crop10.mp4' 'crop' 'BigBuckBunny_640x360' '-' 'BigBuckBunny_640x360:60000-105000'

    # Two same-background transitive bridges (15s PiP from first + 15s PiP from second = 30s; 50% overlap with each end, 0ms between ends).
    $bgBridges = @(
        @{ Name = 'bg_bridge_a1_b1.mp4'; Src1 = $srcBbb; Id1 = 'BigBuckBunny_640x360'; St1 = 60; Src2 = $srcCam; Id2 = 'caminandes_gran_dillama'; St2 = 10 },
        @{ Name = 'bg_bridge_c1_d1.mp4'; Src1 = $srcEd;  Id1 = 'ED_1024'; St1 = 200; Src2 = $srcTos; Id2 = 'tears_of_steel_720p'; St2 = 120 }
    )
    foreach ($br in $bgBridges) {
        $outPath = Join-Path $OutDir $br.Name
        $filter = "[0:v]scale=640:360,setsar=1[bg];[1:v]scale=220:124:flags=bicubic,setsar=1,fps=24,setpts=PTS-STARTPTS[p1];[2:v]scale=220:124:flags=bicubic,setsar=1,fps=24,setpts=PTS-STARTPTS[p2];[p1][p2]concat=n=2:v=1:a=0[pip];[bg][pip]overlay=210:118:shortest=1"
        Invoke-Ffmpeg (@('-y', '-v', 'error', '-loop', '1', '-t', '30', '-i', $backdropImg, '-ss', "$($br.St1)", '-t', '15', '-i', $br.Src1, '-ss', "$($br.St2)", '-t', '15', '-i', $br.Src2, '-filter_complex', $filter) + $encArgs + @($outPath))
        $s1 = "$($br.Id1):$($br.St1 * 1000)-$(($br.St1 + 15) * 1000)"
        $s2 = "$($br.Id2):$($br.St2 * 1000)-$(($br.St2 + 15) * 1000)"
        Add-Manifest $br.Name 'partial_clip' $br.Id1 '-' "$s1,$s2"
    }

    # 2. Group 2: shared_intro_neg (identical 12s intro + distinct 36s body + identical 12s outro = 60s; plus 2 serial bridges)
    $introSpecs = @(
        @{ Name = 'intro_ep0.mp4'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 115; Len = 36 },
        @{ Name = 'intro_ep1.mp4'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 250; Len = 36 },
        @{ Name = 'intro_ep2.mp4'; Src = $srcCam; SrcId = 'caminandes_gran_dillama'; Start = 108; Len = 36 },
        @{ Name = 'intro_ep3.mp4'; Src = $srcEd;  SrcId = 'ED_1024'; Start = 50;  Len = 36 },
        @{ Name = 'intro_ep4.mp4'; Src = $srcEd;  SrcId = 'ED_1024'; Start = 280; Len = 36 },
        @{ Name = 'intro_ep5.mp4'; Src = $srcTos; SrcId = 'tears_of_steel_720p'; Start = 200; Len = 36 }
    )
    foreach ($sp in $introSpecs) {
        $outPath = Join-Path $OutDir $sp.Name
        $filter = "[0:v]fps=24,scale=640:360,setsar=1,setpts=PTS-STARTPTS[v0];[1:v]fps=24,scale=640:360:flags=bicubic,setsar=1,setpts=PTS-STARTPTS[v1];[2:v]fps=24,scale=640:360,setsar=1,setpts=PTS-STARTPTS[v2];[v0][v1][v2]concat=n=3:v=1:a=0[v]"
        Invoke-Ffmpeg (@('-y', '-v', 'error', '-i', $introClip, '-ss', "$($sp.Start)", '-t', "$($sp.Len)", '-i', $sp.Src, '-i', $outroClip, '-filter_complex', $filter, '-map', '[v]') + $encArgs + @($outPath))
        $stMs = $sp.Start * 1000
        $enMs = ($sp.Start + $sp.Len) * 1000
        Add-Manifest $sp.Name 'shared_intro_neg' $sp.SrcId '-' "$($sp.SrcId):$stMs-$enMs"
    }

    # Serial chain bridges: ep0 -- bridge_0_3 -- ep3 -- bridge_3_5 -- ep5
    $introBridges = @(
        @{ Name = 'intro_bridge_0_3.mp4'; Src1 = $srcBbb; Id1 = 'BigBuckBunny_640x360'; St1 = 115; Src2 = $srcEd;  Id2 = 'ED_1024'; St2 = 50 },
        @{ Name = 'intro_bridge_3_5.mp4'; Src1 = $srcEd;  Id1 = 'ED_1024'; St1 = 50; Src2 = $srcTos; Id2 = 'tears_of_steel_720p'; St2 = 200 }
    )
    foreach ($br in $introBridges) {
        $outPath = Join-Path $OutDir $br.Name
        $filter = "[0:v]fps=24,scale=640:360,setsar=1,setpts=PTS-STARTPTS[v0];[1:v]fps=24,scale=640:360:flags=bicubic,setsar=1,setpts=PTS-STARTPTS[v1];[2:v]fps=24,scale=640:360:flags=bicubic,setsar=1,setpts=PTS-STARTPTS[v2];[3:v]fps=24,scale=640:360,setsar=1,setpts=PTS-STARTPTS[v3];[v0][v1][v2][v3]concat=n=4:v=1:a=0[v]"
        Invoke-Ffmpeg (@('-y', '-v', 'error', '-i', $introClip, '-ss', "$($br.St1)", '-t', '18', '-i', $br.Src1, '-ss', "$($br.St2)", '-t', '18', '-i', $br.Src2, '-i', $outroClip, '-filter_complex', $filter, '-map', '[v]') + $encArgs + @($outPath))
        $s1 = "$($br.Id1):$($br.St1 * 1000)-$(($br.St1 + 18) * 1000)"
        $s2 = "$($br.Id2):$($br.St2 * 1000)-$(($br.St2 + 18) * 1000)"
        Add-Manifest $br.Name 'partial_clip' $br.Id1 '-' "$s1,$s2"
    }

    # 3. Group 3: letterbox_neg (6 distinct 45s videos inside identical dark letterbox/pillarbox frame)
    $lboxSpecs = @(
        @{ Name = 'lbox_0.mp4'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 395; Len = 45 },
        @{ Name = 'lbox_1.mp4'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 445; Len = 45 },
        @{ Name = 'lbox_2.mp4'; Src = $srcEd;  SrcId = 'ED_1024'; Start = 480; Len = 45 },
        @{ Name = 'lbox_3.mp4'; Src = $srcEd;  SrcId = 'ED_1024'; Start = 540; Len = 45 },
        @{ Name = 'lbox_4.mp4'; Src = $srcTos; SrcId = 'tears_of_steel_720p'; Start = 420; Len = 45 },
        @{ Name = 'lbox_5.mp4'; Src = $srcTos; SrcId = 'tears_of_steel_720p'; Start = 500; Len = 45 }
    )
    foreach ($sp in $lboxSpecs) {
        $outPath = Join-Path $OutDir $sp.Name
        $vf = 'scale=384:216:flags=bicubic,pad=640:360:128:72:color=#101018,fps=24'
        Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', "$($sp.Start)", '-t', "$($sp.Len)", '-i', $sp.Src, '-vf', $vf) + $encArgs + @($outPath))
        $stMs = $sp.Start * 1000
        $enMs = ($sp.Start + $sp.Len) * 1000
        Add-Manifest $sp.Name 'letterbox_neg' $sp.SrcId '-' "$($sp.SrcId):$stMs-$enMs"
    }

    # 4. Group 4: Positive controls (3 sources x [orig, reencode, variant, 35s clip] = 12 files)
    $posSpecs = @(
        @{ Tag = 'bbb'; Src = $srcBbb; SrcId = 'BigBuckBunny_640x360'; Start = 320; VariantName = 'scale320'; VariantType = 'scale'; VariantVf = 'scale=320:180:flags=bicubic,fps=24' },
        @{ Tag = 'ed';  Src = $srcEd;  SrcId = 'ED_1024';              Start = 400; VariantName = 'crop10';   VariantType = 'crop';  VariantVf = 'scale=640:360:flags=bicubic,crop=iw*0.9:ih*0.9,scale=640:360:flags=bicubic,fps=24' },
        @{ Tag = 'tos'; Src = $srcTos; SrcId = 'tears_of_steel_720p';  Start = 320; VariantName = 'bri15';    VariantType = 'reencode'; VariantVf = 'scale=640:360:flags=bicubic,eq=brightness=0.06,fps=24' }
    )
    foreach ($ps in $posSpecs) {
        $origName = "pos_$($ps.Tag)_orig.mp4"
        $reencName = "pos_$($ps.Tag)_reencode.mp4"
        $varName = "pos_$($ps.Tag)_$($ps.VariantName).mp4"
        $clipName = "pos_$($ps.Tag)_clip35.mp4"

        $stMs = $ps.Start * 1000
        $enMs = ($ps.Start + 60) * 1000
        $clipStMs = ($ps.Start + 10) * 1000
        $clipEnMs = ($ps.Start + 45) * 1000

        Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', "$($ps.Start)", '-t', '60', '-i', $ps.Src, '-vf', 'scale=640:360:flags=bicubic,fps=24') + $encArgs + @((Join-Path $OutDir $origName)))
        Add-Manifest $origName 'source' $ps.SrcId '-' "$($ps.SrcId):$stMs-$enMs"

        Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', "$($ps.Start)", '-t', '60', '-i', $ps.Src, '-vf', 'scale=640:360:flags=bicubic,fps=24', '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '31', '-pix_fmt', 'yuv420p', '-r', '24', '-g', '48', '-an', '-threads', "$Threads", '-movflags', '+faststart', (Join-Path $OutDir $reencName)))
        Add-Manifest $reencName 'reencode' $ps.SrcId '-' "$($ps.SrcId):$stMs-$enMs"

        Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', "$($ps.Start)", '-t', '60', '-i', $ps.Src, '-vf', $ps.VariantVf) + $encArgs + @((Join-Path $OutDir $varName)))
        Add-Manifest $varName $ps.VariantType $ps.SrcId '-' "$($ps.SrcId):$stMs-$enMs"

        Invoke-Ffmpeg (@('-y', '-v', 'error', '-ss', "$($ps.Start + 10)", '-t', '35', '-i', $ps.Src, '-vf', 'scale=640:360:flags=bicubic,fps=24') + $encArgs + @((Join-Path $OutDir $clipName)))
        Add-Manifest $clipName 'partial_clip' $ps.SrcId '-' "$($ps.SrcId):$clipStMs-$clipEnMs"
    }

    $manifestPath = Join-Path $OutDir 'manifest.tsv'
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($manifestPath, (($manifestRows -join "`n") + "`n"), $utf8NoBom)
} finally {
    if (Test-Path -LiteralPath $tmpDir) {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$sw.Stop()
$videoFiles = @(Get-ChildItem -LiteralPath $OutDir -File -Filter '*.mp4')
$totalBytes = ($videoFiles | Measure-Object -Property Length -Sum).Sum
$totalMB = [Math]::Round($totalBytes / 1MB, 2)
Write-Host ("Generated {0} videos ({1} MB) + manifest.tsv in {2:N1}s -> {3}" -f $videoFiles.Count, $totalMB, $sw.Elapsed.TotalSeconds, $OutDir)
