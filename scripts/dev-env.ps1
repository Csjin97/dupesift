<#
.SYNOPSIS
One entry for owned preparation and provenance-checked build/test/eval.
.EXAMPLE
./scripts/dev-env.ps1 doctor
.EXAMPLE
./scripts/dev-env.ps1 prepare -For build
.EXAMPLE
./scripts/dev-env.ps1 build -ArtifactId baseline-43804f2 -Targets all
.EXAMPLE
./scripts/dev-env.ps1 test -Stage T0
.EXAMPLE
./scripts/dev-env.ps1 eval -ArtifactId baseline-43804f2 -Corpus normal -RunId normal-001
.EXAMPLE
./scripts/dev-env.ps1 eval -ArtifactId baseline-43804f2 -ScorerArtifactId candidate-65b91ab -Corpus normal -RunId normal-002
#>
[CmdletBinding()]
param(
    [Parameter(Position=0)][ValidateSet('doctor','prepare','build','test','eval','import')][string]$Action='doctor',
    [string]$Workspace='',
    [string]$Config='', [string]$CommonRoot='',
    [ValidateSet('build','test','eval','config')][string]$For='build',
    [ValidateSet('server','scorers','all')][string]$Targets='all',
    [string]$ArtifactId='', [string]$Corpus='', [string]$RunId='', [string]$ImportDir='',
    [string]$ScorerArtifactId='',
    [string[]]$Stage=@(), [string]$StagesFile='',
    [ValidateRange(0,128)][int]$WorkerLimit=1,
    [ValidateSet('eco','balanced','full')][string]$ThrottleMode='full',
    [switch]$Precise,
    [switch]$GpuInference,
    [ValidateSet('exact','ivf','auto')][string]$PreciseBackend='exact',
    [ValidateRange(1,16)][int]$PreciseSessions=1,
    [ValidateRange(0,1440)][int]$TimeoutMinutes=0
)
$ErrorActionPreference='Stop'
# pwsh on Windows drops error records when it has no console (Orca workers, the test runner's
# redirected stages): a failure showed only exit 1. Write uncaught errors to stderr directly.
trap {
    [Console]::Error.WriteLine("$($_.Exception.Message)`n$($_.InvocationInfo.PositionMessage)")
    exit 1
}
. (Join-Path $PSScriptRoot 'dev-env-common.ps1')
if (-not $Workspace) { $Workspace=Split-Path -Parent $PSScriptRoot }
$context=Get-DevContext -Workspace $Workspace -Config $Config -CommonRoot $CommonRoot
Assert-DevRunner $context $PSCommandPath
if ($Action -eq 'doctor') {
    $report=Get-DevDoctor $context
    if ($ArtifactId) {
        try {
            $a=Resolve-DevArtifact $context.ArtifactRoot $ArtifactId
            $report.artifact=@{id=$ArtifactId;status='ok';source=$a.Manifest.source.sha;manifestSHA256=(Get-DevHash (Join-Path $a.Directory 'manifest.json'))}
        } catch { $report.artifact=@{id=$ArtifactId;status='needs-action';action=$_.Exception.Message} }
    }
    $report | ConvertTo-Json -Depth 8
    if (@($report.checks | Where-Object status -ne 'ok').Count -or ($report.artifact -and $report.artifact.status -ne 'ok')) { exit 2 }
    return
}
if ($Action -eq 'import') { Import-DevFrozenRelease $context $ImportDir $ArtifactId; return }
$requested=$Action; if ($Action -eq 'prepare') { $requested=$For }
if ($requested -eq 'config') {
    if (Test-Path -LiteralPath $context.Config) { throw 'Local map already exists; edit that map rather than overwrite it.' }
    Assert-DevNoLinks $context.Config
    Write-DevJson $context.Config @{schema=1;ffmpeg=$context.Ffmpeg;artifactRoot=$context.ArtifactRoot;corpora=@{}}
    Write-Host "Created local map: $($context.Config)"; return
}
if ($requested -eq 'build') {
    if ($Action -eq 'build') {
        if ($ArtifactId -notmatch '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$') { throw 'build requires a new simple -ArtifactId.' }
        if (Test-Path -LiteralPath (Join-Path $context.ArtifactRoot $ArtifactId)) { throw 'Artifact ID collision; choose a new ID.' }
    }
    Assert-DevClean $context
    if ($Targets -ne 'scorers') { Prepare-DevAssets $context | Out-Null }
    if ($Action -eq 'prepare') { Write-Host 'Requested build prerequisites ready.'; return }
    if (-not $ArtifactId) { throw 'build requires a new -ArtifactId.' }
    Build-DevArtifact $context $ArtifactId $Targets
    return
}
if ($requested -eq 'test') {
    Assert-DevTarget $context | Out-Null
    if ($Stage.Count -eq 0) { throw 'Select the requested -Stage; no implicit full-suite repetition.' }
    Prepare-DevTestInputs $context $Stage $StagesFile
    if ($Action -eq 'prepare') { New-Item -ItemType Directory -Force $context.Output | Out-Null; return }
    $runner=Join-Path $context.Workspace 'scripts/test-run.ps1'
    Remove-DevOldRuns $context 'test-'
    $invoke=@{Stage=$Stage;NoPublish=$true;StopOnFailure=$true;EnvironmentConfig=$context.Config;ResultsRoot=(Join-Path $context.Output ('test-'+[guid]::NewGuid().ToString('N')))}
    if ($StagesFile) { $invoke.StagesFile=$StagesFile }
    # Keep the existing runner's stage selection, exit and Job behavior.
    $global:LASTEXITCODE = 0
    & $runner @invoke
    exit $LASTEXITCODE
}
if (-not $ArtifactId -or -not $Corpus) { throw 'eval requires -ArtifactId and named -Corpus.' }
$corpusInput=Get-DevCorpus $context $Corpus
if ($Action -eq 'prepare') { Resolve-DevEvaluation $context $ArtifactId $Corpus $ScorerArtifactId | Out-Null; Write-Host 'Requested evaluation inputs verified; no workload started.'; return }
Assert-DevIdle $context
if ($RunId -notmatch '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$') { throw 'eval requires a new simple -RunId.' }
$run=Join-Path $context.Workspace "data/eval/$RunId"
Assert-DevNewRun $context $run
$runner='eval-index.ps1'; if ($corpusInput.kind -eq 'real') {$runner='eval-real-index.ps1'}
$params=@{ArtifactId=$ArtifactId;ScorerArtifactId=$ScorerArtifactId;CorpusName=$Corpus;EnvironmentConfig=$context.Config;RunDir=$run;WorkerLimit=$WorkerLimit;ThrottleMode=$ThrottleMode}
if ($TimeoutMinutes -gt 0) { $params.TimeoutMinutes=$TimeoutMinutes }
if ($Precise) {
    $params.Precise=$true
    $params.PreciseBackend=$PreciseBackend
    $params.PreciseSessions=$PreciseSessions
}
if ($GpuInference) {
    if ($runner -ne 'eval-real-index.ps1') { throw '-GpuInference is supported for real corpora only.' }
    $params.GpuInference=$true
}
$global:LASTEXITCODE = 0
& (Join-Path $context.Workspace "scripts/$runner") @params
$indexExitCode=$LASTEXITCODE
if ($indexExitCode -ne 0) {
    Write-Host "Evaluation index runner failed (exit $indexExitCode); preserve evidence at $run. Scoring was not started."
    exit $indexExitCode
}
if ($corpusInput.kind -eq 'real') {
    $scoreId=$ScorerArtifactId; if (-not $scoreId) {$scoreId=$ArtifactId}
    $artifact=Resolve-DevArtifact $context.ArtifactRoot $scoreId
    $db=Copy-DevScoringDatabase $context (Join-Path $run 'dupesift.db') (Join-Path $run 'scoring-input')
    . (Join-Path $context.Workspace 'scripts/test-run.ps1') -LoadFunctionsOnly
    $result=Invoke-LoggedProcess -File (Join-Path $artifact.Directory 'eval_real.exe') -Arguments @($db,$corpusInput.manifest,'--dataset',$corpusInput.dataset,'--json','--out-json',(Join-Path $run 'score.json')) -Cwd $context.Workspace -Log (Join-Path $run 'score.log') -TimeoutMs 600000 -Priority BelowNormal -MemoryLimitMB 4096 -MemoryWarningPercent 75
    if ($result.ExitCode -ne 0 -or $result.TimedOut) { throw 'Real scorer failed; preserve the run and owned scoring copy.' }
}
