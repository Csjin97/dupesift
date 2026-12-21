# Offline split-noref probe runner for one corpus:
# 1. Copies baseline precise DB, extracts split-noref embeddings, writes them into the copy, records all-frame cosines.
# 2. Boots the specified artifact dupesift-server.exe on the copy to run the exact product Level 1 / Route L / grading pass.
# 3. Scores the resulting DB copy with eval_precision.exe or eval_real.exe and dumps parity JSON.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('synthetic_v2', 'vcsl', 'fivr')][string]$Corpus,
    [Parameter(Mandatory)][string]$SrcRunDir,
    [Parameter(Mandatory)][string]$OutDir,
    [string]$ArtifactId = 'student-swap-84356588',
    [string]$OnnxPath = '',
    [string]$ModelDir = '',
    [string]$OnnxRuntimeDir = '',
    [string]$FfmpegPath = '',
    [Parameter(Mandatory)][string]$DevEnvConfig,
    [int]$IntraThreads = 1,
    [int]$Port = 18081
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $ModelDir) { $ModelDir = Join-Path $repoRoot 'vendor\models' }
if (-not $OnnxPath) {
    $mj = Get-Content -LiteralPath (Join-Path $ModelDir 'model.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $OnnxPath = Join-Path $ModelDir ([string]$mj.onnx_file)
}
if (-not $FfmpegPath) {
    $ffDir = if ($env:DUPESIFT_FFMPEG_DIR) { $env:DUPESIFT_FFMPEG_DIR } else { Join-Path $repoRoot 'vendor\ffmpeg\windows-x86_64' }
    $FfmpegPath = Join-Path $ffDir 'ffmpeg.exe'
}
if (-not $OnnxRuntimeDir) { $OnnxRuntimeDir = Join-Path $repoRoot 'vendor\onnxruntime\windows-x86_64' }
$tmpDir = Join-Path $repoRoot 'data\tmp'
New-Item -ItemType Directory -Force $tmpDir | Out-Null
$env:TEMP = $tmpDir
$env:TMP = $tmpDir

. (Join-Path $repoRoot 'scripts\dev-env-common.ps1')
. (Join-Path $repoRoot 'scripts\eval-common.ps1')
. (Join-Path $repoRoot 'scripts\eval-priority.ps1')

$devContext = Get-DevContext -Workspace $repoRoot -Config $DevEnvConfig
Assert-DevIdle $devContext
$resolved = Resolve-DevEvaluation $devContext $ArtifactId $Corpus ''
$artifactDir = $resolved.Artifact.Directory
$serverExe = Join-Path $artifactDir 'dupesift-server.exe'

$srcDb = Join-Path $SrcRunDir 'dupesift.db'
if (-not (Test-Path -LiteralPath $srcDb)) { throw "Source P0 DB not found: $srcDb" }

# Step 1: Offline split-noref extraction + all-frame cosine comparison
Write-Host "=== [1/3] Extracting split-noref precise embeddings for $Corpus ==="
& python (Join-Path $PSScriptRoot 'run_split_noref_probe.py') `
    --src-db $srcDb `
    --out-dir $OutDir `
    --onnx $OnnxPath `
    --ffmpeg $FfmpegPath `
    --intra-threads $IntraThreads
if ($LASTEXITCODE -ne 0) { throw "run_split_noref_probe.py failed (exit $LASTEXITCODE)" }

# Step 2: Run exact product Level 1 / Route L / grading pass via frozen dupesift-server.exe
Write-Host "=== [2/3] Running product Level 1 / Route L / grading pass on copied DB ==="
$env:DUPESIFT_DATA_DIR = $OutDir
$env:DUPESIFT_HOST = '127.0.0.1'
$env:DUPESIFT_PORT = "$Port"
$env:DUPESIFT_HEADLESS = '1'
$env:DUPESIFT_FFMPEG_DIR = Split-Path -Parent $FfmpegPath
$env:DUPESIFT_MODEL_DIR = $ModelDir
$env:DUPESIFT_ONNXRUNTIME_DIR = $OnnxRuntimeDir
$preciseState = Enter-EvalPrecise -Precise -PreciseBackend 'exact' -PreciseSessions 1 -RunDir $OutDir -RepoRoot $repoRoot
$MemoryLimitMB = 4096
$MemoryWarningPercent = 75

$session = Start-EvalServer $serverExe $repoRoot $OutDir $Port $MemoryLimitMB $MemoryWarningPercent
try {
    Wait-EvalReady $session.Base { Test-EvalMemory $session }
    Start-EvalIndexCommand $session
    $stable = 0
    $deadline = (Get-Date).AddMinutes(20)
    while ($stable -lt 3) {
        if ((Get-Date) -gt $deadline) { throw 'Product Level 1 / grading pass timed out' }
        1..3 | ForEach-Object { Start-Sleep -Seconds 1; Test-EvalMemory $session }
        $p = Invoke-Rpc $session 'daemon_progress'
        $e = Invoke-Rpc $session 'engine_status'
        $queued = $p.pending + $p.running + $p.partial_pending + $p.partial_running + $p.precise_pending
        $busy = $p.folder_scanning -or $queued -gt 0 -or $e.matching -or ($p.precise_phase -ne 'idle')
        if ($p.done -gt 0 -and -not $busy -and (Test-EvalPreciseIdleProgress $p $preciseState)) {
            $stable++
        } else {
            $stable = 0
        }
        Write-Host ("Regrade pass: done={0} precise={1}/{2}/{3}/{4} matching={5}" -f `
            $p.done, $p.precise_pending, $p.precise_done, $p.precise_phase, $p.precise_last_pass_finished_at, $e.matching)
    }
    $preciseSummary = Get-EvalPreciseSummary $p $preciseState
    Assert-EvalPreciseComplete $preciseSummary
} finally {
    try {
        Stop-EvalServer $session
    } finally {
        'DUPESIFT_DATA_DIR', 'DUPESIFT_HOST', 'DUPESIFT_PORT', 'DUPESIFT_HEADLESS' |
            ForEach-Object { Remove-Item "Env:$_" -ErrorAction SilentlyContinue }
        Exit-EvalPrecise $preciseState
    }
}
Assert-EvalPreciseNoPcaFallback $OutDir

# Step 3: Score + dump parity
Write-Host "=== [3/3] Scoring and dumping parity for $Corpus ==="
$scoreCopyDir = Join-Path $OutDir 'scoring-input'
if (Test-Path -LiteralPath $scoreCopyDir) { Remove-Item -LiteralPath $scoreCopyDir -Recurse -Force }
$scoreDb = Copy-DevScoringDatabase $devContext (Join-Path $OutDir 'dupesift.db') $scoreCopyDir
. (Join-Path $repoRoot 'scripts\test-run.ps1') -LoadFunctionsOnly

if ($resolved.Corpus.kind -eq 'synthetic') {
    $scorer = Join-Path $artifactDir 'eval_precision.exe'
    $scoreLog = Join-Path $OutDir 'scorer.out.log'
    $res = Invoke-LoggedProcess -File $scorer -Arguments @($scoreDb, $resolved.Corpus.manifest) -Cwd $repoRoot -Log $scoreLog -TimeoutMs 600000 -Priority BelowNormal -MemoryLimitMB 4096 -MemoryWarningPercent 75
    if ($res.ExitCode -ne 0 -or $res.TimedOut) { throw "eval_precision failed (exit $($res.ExitCode))" }
    Get-Content -Encoding UTF8 $scoreLog | Out-File -Encoding utf8 -FilePath (Join-Path $OutDir 'report.txt')
} else {
    $scorer = Join-Path $artifactDir 'eval_real.exe'
    $res = Invoke-LoggedProcess -File $scorer -Arguments @($scoreDb, $resolved.Corpus.manifest, '--dataset', $resolved.Corpus.dataset, '--json', '--out-json', (Join-Path $OutDir 'score.json')) -Cwd $repoRoot -Log (Join-Path $OutDir 'score.log') -TimeoutMs 600000 -Priority BelowNormal -MemoryLimitMB 4096 -MemoryWarningPercent 75
    if ($res.ExitCode -ne 0 -or $res.TimedOut) { throw "eval_real failed (exit $($res.ExitCode))" }
}

& python (Join-Path $repoRoot 'scripts\dump_pipeline_parity.py') --run $OutDir --out (Join-Path $OutDir 'parity.json')
if ($LASTEXITCODE -ne 0) { throw "dump_pipeline_parity.py failed" }
Write-Host "Completed split-noref probe for $Corpus in $OutDir"
exit 0
