# 삭제를 수반하는 평가 실행기의 잘못된 출력 경로를 서버 기동 전에 거부하는지 검사한다.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
. (Join-Path $repo 'scripts/eval-index.ps1') -LoadFunctionsOnly

$grid = Get-Command (Join-Path $repo 'scripts/measure_g1_grid.ps1')
foreach ($name in @('MemoryLimitMB', 'MemoryWarningPercent')) {
    if (-not $grid.Parameters.ContainsKey($name)) { throw "G1 grid has no $name memory control" }
}

function Start-LimitedProcess { @{Process = @{HasExited = $false}; Job = 17} }
function Write-JobMemoryState {
    param($Job, $Path, $MemoryLimitMB, $MemoryWarningPercent, $FailureReason)
    if ($Job -ne 17 -or $MemoryLimitMB -ne 1234 -or $MemoryWarningPercent -ne 61) {
        throw 'Memory accounting lost the session limits'
    }
    @{failure_reason = $FailureReason}
}
try {
    $session = Start-EvalServer 'synthetic-server' $repo $repo 18181 1234 61 -RecordSamples
    Test-EvalMemory $session
    if ($session.MemorySamples.Count -ne 1 -or $session.Base -ne 'http://127.0.0.1:18181') {
        throw 'Evaluation session lost its first memory sample or port'
    }
} finally {
    Remove-Item Function:Start-LimitedProcess,Function:Write-JobMemoryState
}

$preciseRoot = Join-Path $repo ('test-results/eval-precise-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path (Join-Path $preciseRoot 'vendor/models/files') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $preciseRoot 'vendor/onnxruntime/windows-x86_64') | Out-Null
Set-Content -LiteralPath (Join-Path $preciseRoot 'vendor/models/MANIFEST.toml') -Encoding UTF8 -Value @'
file = "model.onnx"
pca_file = "pca.bin"
'@
Set-Content -LiteralPath (Join-Path $preciseRoot 'vendor/models/files/model.onnx') -Value 'model'
Set-Content -LiteralPath (Join-Path $preciseRoot 'vendor/models/pca.bin') -Value 'pca'
Set-Content -LiteralPath (Join-Path $preciseRoot 'vendor/onnxruntime/windows-x86_64/onnxruntime.dll') -Value 'ort'
$preciseRun = Join-Path $preciseRoot 'run'
New-Item -ItemType Directory -Force -Path $preciseRun | Out-Null
$previousModelDir = $env:DUPESIFT_MODEL_DIR
$previousRuntimeDir = $env:DUPESIFT_ONNXRUNTIME_DIR
$previousPreciseEval = $env:DUPESIFT_PRECISE_EVAL
try {
    $env:DUPESIFT_PRECISE_EVAL = $null
    $state = Enter-EvalPrecise -Precise -PreciseBackend exact -PreciseSessions 1 -RunDir $preciseRun -RepoRoot $preciseRoot
    if ($env:DUPESIFT_PRECISE_EVAL -ne 'backend=exact,sessions=1') { throw 'precise backend/session override not staged' }
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'model.onnx'))) { throw 'precise model not staged' }
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'pca.bin'))) { throw 'precise PCA not staged' }
    Exit-EvalPrecise $state

    # Tracked in-repo layout: vendor/models/model.json + vendor/models/<onnx> (no vendor/models/files/)
    $trackedRoot = Join-Path $preciseRoot 'tracked-repo'
    New-Item -ItemType Directory -Force -Path (Join-Path $trackedRoot 'vendor/models') | Out-Null
    New-Item -ItemType Directory -Force -Path (Join-Path $trackedRoot 'vendor/onnxruntime/windows-x86_64') | Out-Null
    Set-Content -LiteralPath (Join-Path $trackedRoot 'vendor/models/tracked_student.onnx') -Value 'tracked-onnx'
    Set-Content -LiteralPath (Join-Path $trackedRoot 'vendor/models/pca.bin') -Value 'tracked-pca'
    Set-Content -LiteralPath (Join-Path $trackedRoot 'vendor/models/model.json') -Encoding UTF8 -Value @'
{
  "schema_version": 1,
  "model_id": "tracked_student_v1",
  "onnx_file": "tracked_student.onnx",
  "onnx_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "input": { "name": "input", "size": 256, "layout": "nchw", "mean": [0.485, 0.456, 0.406], "std": [0.229, 0.224, 0.225] },
  "output": { "name": "output", "dims": 512 },
  "pca": { "id": "pca_v2", "file": "pca.bin", "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "dims": 128 }
}
'@
    Set-Content -LiteralPath (Join-Path $trackedRoot 'vendor/onnxruntime/windows-x86_64/onnxruntime.dll') -Value 'ort'
    $trackedRun = Join-Path $preciseRoot 'run-tracked'
    New-Item -ItemType Directory -Force -Path $trackedRun | Out-Null
    $trackedState = Enter-EvalPrecise -Precise -PreciseBackend exact -PreciseSessions 1 -RunDir $trackedRun -RepoRoot $trackedRoot
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'model.json'))) { throw 'tracked model.json not staged' }
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'tracked_student.onnx'))) { throw 'tracked onnx not staged' }
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'pca.bin'))) { throw 'tracked pca not staged' }
    Exit-EvalPrecise $trackedState

    # HIGH-3 regression: student model.json in DUPESIFT_MODEL_DIR overrides MANIFEST.toml
    $studentDir = Join-Path $preciseRoot 'student-model'
    New-Item -ItemType Directory -Force -Path $studentDir | Out-Null
    Set-Content -LiteralPath (Join-Path $studentDir 'student.onnx') -Value 'student-onnx'
    Set-Content -LiteralPath (Join-Path $studentDir 'student_pca.bin') -Value 'student-pca'
    Set-Content -LiteralPath (Join-Path $studentDir 'model.json') -Encoding UTF8 -Value @'
{
  "schema_version": 1,
  "model_id": "student_v1",
  "onnx_file": "student.onnx",
  "onnx_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "input": { "name": "input", "size": 224, "layout": "nchw", "mean": [0.485, 0.456, 0.406], "std": [0.229, 0.224, 0.225] },
  "output": { "name": "output", "dims": 256 },
  "pca": { "id": "student_pca_v1", "file": "student_pca.bin", "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "dims": 128 }
}
'@
    $studentRun = Join-Path $preciseRoot 'run-student'
    New-Item -ItemType Directory -Force -Path $studentRun | Out-Null
    $env:DUPESIFT_MODEL_DIR = $studentDir
    $studentState = Enter-EvalPrecise -Precise -PreciseBackend exact -PreciseSessions 1 -RunDir $studentRun -RepoRoot $preciseRoot
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'model.json'))) { throw 'student model.json not staged' }
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'student.onnx'))) { throw 'student onnx_file not staged' }
    if (-not (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'student_pca.bin'))) { throw 'student pca.file not staged' }
    if (Test-Path -LiteralPath (Join-Path $env:DUPESIFT_MODEL_DIR 'model.onnx')) { throw 'SSCD MANIFEST.toml model should not be staged for student' }
    Exit-EvalPrecise $studentState
    $env:DUPESIFT_MODEL_DIR = $null
    $preciseRun2 = Join-Path $preciseRoot 'run2'
    $env:DUPESIFT_PRECISE_EVAL = 'sessions=4, spin = 0,spin=2, split_decode_threads = 4,split_decode_threads=0,split_decode_threads=9'
    New-Item -ItemType Directory -Force -Path $preciseRun2 | Out-Null
    $state = Enter-EvalPrecise -Precise -PreciseBackend exact -PreciseSessions 1 -RunDir $preciseRun2 -RepoRoot $preciseRoot
    if ($env:DUPESIFT_PRECISE_EVAL -ne 'backend=exact,sessions=1,spin=0,split_decode_threads=4') { throw 'evaluation overrides not isolated' }
    $summary = Get-EvalPreciseSummary ([pscustomobject]@{
        precise_done = 4
        precise_failed = 0
        precise_pending = 0
        precise_last_pass_finished_at = 123
    }) $state
    Assert-EvalPreciseComplete $summary
    if ($summary.backend -ne 'exact' -or $summary.sessions -ne 1) { throw 'precise metrics do not record overrides' }
    $badSummary = Get-EvalPreciseSummary ([pscustomobject]@{
        precise_done = 4
        precise_failed = 1
        precise_pending = 2
        precise_last_pass_finished_at = 123
    }) $state
    $rejected = $false
    try { Assert-EvalPreciseComplete $badSummary } catch { if ($_.Exception.Message -match 'failed 1.*pending 2') { $rejected = $true } else { throw } }
    if (-not $rejected) { throw 'incomplete precise run accepted' }
    Set-Content -LiteralPath (Join-Path $preciseRun 'server.out.log') -Encoding UTF8 -Value 'precise scan PCA matrix not found; level 1 uses 512-d windows'
    $rejected = $false
    try { Assert-EvalPreciseNoPcaFallback $preciseRun } catch { if ($_.Exception.Message -match 'PCA') { $rejected = $true } else { throw } }
    if (-not $rejected) { throw 'precise PCA fallback accepted' }
} finally {
    Exit-EvalPrecise $state
    if ($null -ne $previousModelDir) { $env:DUPESIFT_MODEL_DIR = $previousModelDir } else { Remove-Item Env:DUPESIFT_MODEL_DIR -ErrorAction SilentlyContinue }
    if ($null -ne $previousRuntimeDir) { $env:DUPESIFT_ONNXRUNTIME_DIR = $previousRuntimeDir } else { Remove-Item Env:DUPESIFT_ONNXRUNTIME_DIR -ErrorAction SilentlyContinue }
    if ($null -ne $previousPreciseEval) { $env:DUPESIFT_PRECISE_EVAL = $previousPreciseEval } else { Remove-Item Env:DUPESIFT_PRECISE_EVAL -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $preciseRoot -Recurse -Force
}
$realParams = (Get-Command (Join-Path $repo 'scripts/eval-real-index.ps1')).Parameters.Keys
foreach ($name in @('Precise', 'PreciseBackend', 'PreciseSessions')) {
    if ($name -notin $realParams) { throw "eval-real-index missing $name parameter" }
}
$script:ReadyRequests = 0
function Invoke-WebRequest {
    param([switch]$UseBasicParsing, [string]$Uri, [int]$TimeoutSec)
    if (-not $Uri.EndsWith('/health/ready')) { throw 'liveness로 엔진 준비를 판정함' }
    if ($TimeoutSec -ne 5) { throw '단일 준비 요청에 제한 시간이 없음' }
    $script:ReadyRequests++
    if ($script:ReadyRequests -eq 1) { throw 'synthetic 503: inspecting' }
    [pscustomobject]@{ StatusCode = 200 }
}
function Start-Sleep { param([int]$Milliseconds) }
Wait-EvalReady 'http://synthetic.invalid'
if ($script:ReadyRequests -ne 2) { throw '엔진 준비 전 503을 기다리지 않음' }
Remove-Item Function:Invoke-WebRequest,Function:Start-Sleep
. (Join-Path $repo 'scripts/eval-priority.ps1')
$child = Start-Process powershell -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 30' -WindowStyle Hidden -PassThru
$null = $child.Handle
$job = $null
try {
    $job = New-EvalPriorityJob $child
    $child.Refresh()
    if ($child.PriorityClass -notin @('BelowNormal', 'Idle')) { throw '평가 작업의 낮은 우선순위를 적용하지 못함' }
    try { $child.PriorityClass = 'Normal' } catch {}
    $child.Refresh()
    if ($child.PriorityClass -notin @('BelowNormal', 'Idle')) { throw '자식 프로세스가 평가 우선순위를 다시 올림' }
    if ([dupesiftEvalPriority]::PeakCommitted($job) -le 0) { throw '평가 작업의 메모리 고점을 읽지 못함' }
} finally {
    if (-not $child.HasExited) { Stop-Process -Id $child.Id }
    $child.WaitForExit(5000) | Out-Null
    if ($job) { [dupesiftEvalPriority]::Close($job) }
}
$fixture = Join-Path $repo ('test-results/eval-path-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null
$files = @('manifest.tsv', 'dupesift-server.exe', 'eval_precision.exe', 'keep.txt')
foreach ($name in $files) { [IO.File]::WriteAllText((Join-Path $fixture $name), 'synthetic') }
try {
    foreach ($target in @($repo, (Join-Path $repo 'test-results'), $fixture, (Join-Path $fixture 'nested-run'))) {
        $rejected = $false
        try {
            & (Join-Path $repo 'scripts/eval-index.ps1') -Corpus $fixture -BinaryDir $fixture -RunDir $target
        } catch {
            if ($_.Exception.Message -notmatch '^RunDir') { throw }
            $rejected = $true
        }
        if (-not $rejected) { throw '보호해야 할 출력 경로를 허용함' }
        if (-not (Test-Path -LiteralPath (Join-Path $fixture 'keep.txt'))) { throw '입력 파일을 삭제함' }
    }
    # A non-empty run folder without the ownership marker is refused, not deleted.
    $unowned = Join-Path $repo ('test-results/eval-unowned-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $unowned | Out-Null
    [IO.File]::WriteAllText((Join-Path $unowned 'keep.txt'), 'synthetic')
    try {
        $rejected = $false
        try {
            & (Join-Path $repo 'scripts/eval-index.ps1') -Corpus $fixture -BinaryDir $fixture -RunDir $unowned
        } catch {
            if ($_.Exception.Message -notmatch 'lacks ownership marker') { throw }
            $rejected = $true
        }
        if (-not $rejected -or -not (Test-Path -LiteralPath (Join-Path $unowned 'keep.txt'))) { throw '소유 표시 없는 출력 폴더를 지움' }
    } finally {
        Remove-Item -LiteralPath $unowned -Recurse -Force
    }
    Write-Host 'PASS: precise setup/completion/PCA, readiness 503→200, priority enforcement, path refusal, ownership marker'
} finally {
    foreach ($name in $files) { Remove-Item -LiteralPath (Join-Path $fixture $name) -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $fixture
}
