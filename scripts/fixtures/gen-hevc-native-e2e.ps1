
[CmdletBinding()]
param(
    [string]$Ffmpeg = 'ffmpeg'
)

$ErrorActionPreference = 'Continue'

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$dir = Join-Path $repoRoot 'crates/dupesift-parser/tests/fixtures/hevc-native-e2e'
New-Item -ItemType Directory -Force -Path $dir | Out-Null

$clips = @(
    @{ name = 'clip';  size = '160x90';  qp = 27 }
)

foreach ($c in $clips) {
    $mkv = Join-Path $dir "$($c.name).mkv"

    $x265 = "keyint=60:min-keyint=60:scenecut=0:open-gop=0:bframes=0:aq-mode=0:wpp=0:qp=$($c.qp):log-level=error"
    & $Ffmpeg -hide_banner -v error -y -f lavfi -i "testsrc2=size=$($c.size):rate=24:duration=6" `
        -c:v libx265 -pix_fmt yuv420p -profile:v main -x265-params $x265 $mkv
    if ($LASTEXITCODE -ne 0) { throw "Fixture encode failed: $mkv" }
    Write-Host "wrote $mkv"
}
