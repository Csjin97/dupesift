
[CmdletBinding()]
param(
    [string]$Ffmpeg = 'ffmpeg'
)

$ErrorActionPreference = 'Continue'
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$outDir = Join-Path $repoRoot 'crates/dupesift-parser/tests/fixtures/h264-native-e2e'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$baselineArgs = @('-coder', '0', '-profile:v', 'baseline', '-bf', '0')
$highArgs = @('-coder', '1', '-profile:v', 'high', '-bf', '0')
$corpus = @(
    @{ name = 'testsrc2_160_90';      size = '160x90';  filter = 'testsrc2';  codec = $baselineArgs; mkv = $true },
    @{ name = 'smptebars_176_144';    size = '176x144'; filter = 'smptebars'; codec = $baselineArgs; mkv = $false },
    @{ name = 'testsrc2_high_160_90'; size = '160x90';  filter = 'testsrc2';  codec = $highArgs;     mkv = $false }
)

foreach ($c in $corpus) {
    $mp4 = Join-Path $outDir "$($c.name).mp4"
    $lavfi = "$($c.filter)=size=$($c.size):rate=10"

    & $Ffmpeg -y -f lavfi -i $lavfi -t 6 `
        -c:v libx264 @($c.codec) -g 25 -keyint_min 25 `
        -pix_fmt yuv420p -crf 23 $mp4 2>$null
    if ($LASTEXITCODE -ne 0) { throw "encode failed for $($c.name)" }

    if ($c.mkv) {
        $mkv = Join-Path $outDir "$($c.name).mkv"
        & $Ffmpeg -y -i $mp4 -map 0:v:0 -c copy $mkv 2>$null
        if ($LASTEXITCODE -ne 0) { throw "remux to mkv failed for $($c.name)" }
    }

    Write-Host "generated $($c.name) ($($c.size))"
}

Write-Host "native-e2e corpus written to $outDir"
