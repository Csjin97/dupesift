# 합성 코퍼스를 실제 dupesift-server 경로로 인덱싱하고 정밀도·recall을 출력한다.
# 서버는 임시 데이터 폴더와 번들 ffmpeg(vendor/ffmpeg)로 실행한다.
[CmdletBinding()]
param(
    [string]$Corpus = '',
    [string]$RunDir = '',
    # 비교할 소스에서 빌드한 바이너리를 같은 이름으로 별도 보관할 수 있다.
    [string]$BinaryDir = '',
    [string]$ArtifactId = '',
    [string]$ScorerArtifactId = '',
    [string]$CorpusName = '',
    [string]$EnvironmentConfig = '',
    # 0은 제품의 적응형 상한, 양수는 비교 중 사용자 활동에 따른 worker 수 변동을 막는다.
    [ValidateRange(0, 128)]
    [int]$WorkerLimit = 0,
    [int]$Port = 18080,
    [int]$TimeoutMinutes = 180,
    # full은 코어를 전부 디코드에 써서 작업 중인 PC가 멈출 수 있다. 처리량 측정이 아니면 balanced로 둔다.
    [ValidateSet('eco', 'balanced', 'full')]
    [string]$ThrottleMode = 'balanced',
    [ValidateRange(64, 65536)]
    [int]$MemoryLimitMB = 4096,
    [ValidateRange(1, 100)]
    [int]$MemoryWarningPercent = 75,
    [switch]$Precise,
    [ValidateSet('exact', 'ivf', 'auto')]
    [string]$PreciseBackend = 'exact',
    # Extraction sessions are otherwise sized from the adaptive worker budget, which follows PC
    # activity: one run got 3 sessions (2.1 GB peak, faster) and the next 1 (0.75 GB), so backend
    # comparisons mixed in a session-count difference. Pin it.
    [ValidateRange(1, 16)]
    [int]$PreciseSessions = 1,
    [switch]$LoadFunctionsOnly
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'eval-common.ps1')
if ($LoadFunctionsOnly) { return }
. (Join-Path $PSScriptRoot 'eval-priority.ps1')
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
# PowerShell 5.1은 param 기본값 안에서 $PSScriptRoot가 비어 있으므로 여기서 기본 경로를 정한다.
$repoRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'dev-env-common.ps1')
$resolvedFfmpeg = ''
if ($ArtifactId) {
    $devContext = Get-DevContext -Workspace $repoRoot -Config $EnvironmentConfig
    $resolved = Resolve-DevEvaluation $devContext $ArtifactId $CorpusName $ScorerArtifactId
    if ($resolved.Corpus.kind -ne 'synthetic') { throw 'Use eval-real-index for a real named corpus.' }
    $BinaryDir = $resolved.Artifact.Directory
    $Corpus = $resolved.Corpus.path
    $resolvedFfmpeg = $resolved.Ffmpeg
    Assert-DevNewRun $devContext $RunDir
    Assert-DevIdle $devContext
}
if ($Corpus -eq '') { $Corpus = Join-Path $repoRoot 'data/eval/corpus' }
if ($RunDir -eq '') { $RunDir = Join-Path $repoRoot 'data/eval/run' }
if ($BinaryDir -eq '') { throw 'Select -ArtifactId and -CorpusName through dev-env eval; no implicit target/release fallback.' }
$server = Join-Path $BinaryDir 'dupesift-server.exe'
$scorer = Join-Path $BinaryDir 'eval_precision.exe'
if ($ArtifactId) { $scorer = Join-Path $resolved.Scorer.Directory 'eval_precision.exe' }
$manifest = Join-Path $Corpus 'manifest.tsv'
if ($ArtifactId -and [IO.Path]::GetFullPath($manifest) -ne [IO.Path]::GetFullPath($resolved.Corpus.manifest)) { throw 'Synthetic manifest must be the named corpus manifest.tsv.' }
if (-not (Test-Path $server)) { throw "서버 바이너리 없음: scripts/windows/build-server.bat을 먼저 실행" }
if (-not (Test-Path $manifest)) { throw "manifest 없음: eval_corpus를 먼저 실행 ($manifest)" }
if (-not (Test-Path $scorer)) { throw 'eval_precision 바이너리 없음: cargo build -p dupesift-membench --release --bin eval_precision을 먼저 실행' }
$RunDir = [IO.Path]::GetFullPath($RunDir)
$allowedRoots = @((Join-Path $repoRoot 'test-results'), (Join-Path $repoRoot 'data/eval'))
$safeRunDir = $false
foreach ($allowedRoot in $allowedRoots) {
    $prefix = [IO.Path]::GetFullPath($allowedRoot).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    if ($RunDir.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { $safeRunDir = $true }
}
$corpusPrefix = [IO.Path]::GetFullPath($Corpus).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
$runPrefix = $RunDir.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
if (-not $safeRunDir -or $corpusPrefix.StartsWith($runPrefix, [StringComparison]::OrdinalIgnoreCase) -or $runPrefix.StartsWith($corpusPrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'RunDir는 저장소 test-results/ 또는 data/eval/ 아래의 코퍼스와 분리된 전용 하위 폴더여야 함'
}
$ancestor = $RunDir
while ($ancestor) {
    if ((Test-Path -LiteralPath $ancestor) -and ((Get-Item -LiteralPath $ancestor -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'RunDir와 상위 경로에 junction 또는 심볼릭 링크를 사용할 수 없음'
    }
    $ancestor = Split-Path -Parent $ancestor
}
if (Test-Path -LiteralPath $RunDir) {
    if (Get-ChildItem -LiteralPath $RunDir -Force -Recurse -Attributes ReparsePoint) {
        throw 'RunDir 내부 링크를 확인한 뒤 사용자가 정리해야 함'
    }
    Remove-Item -LiteralPath $RunDir -Recurse -Force
}
New-Item -ItemType Directory -Force $RunDir | Out-Null
if ($ArtifactId) { Write-DevJson (Join-Path $RunDir 'input-manifest.json') @{artifactId=$ArtifactId;artifactManifestSHA256=(Get-DevHash (Join-Path $BinaryDir 'manifest.json'));sourceSHA=$resolved.Artifact.Manifest.source.sha;scorerId=$resolved.Scorer.Manifest.id;scorerManifestSHA256=(Get-DevHash (Join-Path $resolved.Scorer.Directory 'manifest.json'));corpus=$CorpusName;labelsSHA256=(Get-DevHash $manifest)} }

Invoke-EvalIndexing -Server $server -RepoRoot $repoRoot -Folder $Corpus -RunDir $RunDir -Port $Port `
    -WorkerLimit $WorkerLimit -ThrottleMode $ThrottleMode -TimeoutMinutes $TimeoutMinutes `
    -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent -ResolvedFfmpeg $resolvedFfmpeg `
    -Precise $Precise.IsPresent -PreciseBackend $PreciseBackend -PreciseSessions $PreciseSessions

$report = Join-Path $RunDir 'report.txt'
# PS 5.1의 Tee-Object는 UTF-16으로 써서 전후 보고서를 diff할 수 없으므로 UTF-8로 저장한다.
# PS 5.1은 외부 프로그램 출력을 콘솔 코드 페이지(한국어 Windows는 CP949)로 읽어 UTF-8 한글이 깨지므로,
# 받는 동안만 UTF-8로 읽는다.
$previousEncoding = [Console]::OutputEncoding
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
    $scoreLog = Join-Path $RunDir 'scorer.out.log'
    . (Join-Path $PSScriptRoot 'test-run.ps1') -LoadFunctionsOnly -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent
    $scoreDb = Copy-DevScoringDatabase (Get-DevContext -Workspace $repoRoot) (Join-Path $RunDir 'dupesift.db') (Join-Path $RunDir 'scoring-input')
    $scoreRun = Invoke-LoggedProcess -File $scorer -Arguments @($scoreDb, $manifest) -Cwd $repoRoot -Log $scoreLog -TimeoutMs 600000 -Priority BelowNormal -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent
    $output = Get-Content -Encoding UTF8 $scoreLog
    $exit = $scoreRun.ExitCode
} finally {
    [Console]::OutputEncoding = $previousEncoding
}
$output | Out-File -Encoding utf8 -FilePath $report
$output | ForEach-Object { Write-Host $_ }
if ($exit -ne 0) {
    [ordered]@{ status = 'failed'; failure_reason = 'scorer-failed'; scorer_exit_code = $exit; memory = $scoreRun.Memory } | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $RunDir 'result.json')
    throw "eval_precision 실패 (exit $exit)"
}
[ordered]@{
    status = 'completed'
    scorer_exit_code = $exit
    server_sha256 = (Get-DevHash $server)
    scorer_sha256 = (Get-DevHash $scorer)
    manifest_sha256 = (Get-DevHash $manifest)
} | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $RunDir 'result.json')
Write-Host "보고서: $report"
exit 0
