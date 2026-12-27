# Real-world dataset indexer for dupesift-server evaluation.
[CmdletBinding()]
param(
    [string]$Folder = '',
    [Parameter(Mandatory = $true)]
    [string]$RunDir,
    [string]$BinaryDir = '',
    [string]$ArtifactId = '',
    [string]$ScorerArtifactId = '',
    [string]$CorpusName = '',
    [string]$EnvironmentConfig = '',
    [ValidateRange(0, 128)]
    [int]$WorkerLimit = 1,
    [int]$Port = 18080,
    [int]$TimeoutMinutes = 180,
    [ValidateSet('eco', 'balanced', 'full')]
    [string]$ThrottleMode = 'full',
    [ValidateRange(64, 65536)]
    [int]$MemoryLimitMB = 4096,
    [ValidateRange(1, 100)]
    [int]$MemoryWarningPercent = 75,
    [switch]$Precise,
    [switch]$GpuInference,
    [ValidateSet('exact', 'ivf', 'auto')]
    [string]$PreciseBackend = 'exact',
    [ValidateRange(1, 16)]
    [int]$PreciseSessions = 1,
    [string]$RepoRoot = ''
)

$ErrorActionPreference = 'Stop'
if (-not $RepoRoot) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
}
. (Join-Path $PSScriptRoot 'dev-env-common.ps1')
$resolvedFfmpeg = ''
if ($ArtifactId) {
    $devContext = Get-DevContext -Workspace $RepoRoot -Config $EnvironmentConfig
    Assert-DevRunner $devContext $PSCommandPath
    $resolved = Resolve-DevEvaluation $devContext $ArtifactId $CorpusName $ScorerArtifactId
    if ($resolved.Corpus.kind -ne 'real') { throw 'Use eval-index for a synthetic named corpus.' }
    $BinaryDir = $resolved.Artifact.Directory
    $Folder = $resolved.Corpus.path
    $resolvedFfmpeg = $resolved.Ffmpeg
    Assert-DevNewRun $devContext $RunDir
    Assert-DevIdle $devContext
}
if (-not $Folder -or -not $BinaryDir) { throw 'Use dev-env eval -ArtifactId and -Corpus, or explicit owned fixture paths.' }

. (Join-Path $PSScriptRoot 'eval-common.ps1')

. (Join-Path $RepoRoot 'scripts/eval-priority.ps1')
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$server = Join-Path $BinaryDir 'dupesift-server.exe'
if (-not (Test-Path $server)) { throw "Server binary not found at $server" }
if (-not (Test-Path $Folder)) { throw "Target folder not found at $Folder" }

$RunDir = Initialize-EvalRunDir -RunDir $RunDir -InputFolder $Folder -RepoRoot $RepoRoot
if ($ArtifactId) { Write-DevJson (Join-Path $RunDir 'input-manifest.json') @{artifactId=$ArtifactId;artifactManifestSHA256=(Get-DevHash (Join-Path $BinaryDir 'manifest.json'));sourceSHA=$resolved.Artifact.Manifest.source.sha;scorerId=$resolved.Scorer.Manifest.id;scorerManifestSHA256=(Get-DevHash (Join-Path $resolved.Scorer.Directory 'manifest.json'));corpus=$CorpusName;labelsSHA256=(Get-DevHash $resolved.Corpus.manifest)} }

Invoke-EvalIndexing -Server $server -RepoRoot $repoRoot -Folder $Folder -RunDir $RunDir -Port $Port `
    -WorkerLimit $WorkerLimit -ThrottleMode $ThrottleMode -TimeoutMinutes $TimeoutMinutes `
    -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent -ResolvedFfmpeg $resolvedFfmpeg `
    -Precise $Precise.IsPresent -PreciseBackend $PreciseBackend -PreciseSessions $PreciseSessions -GpuInference:$GpuInference -RequireComplete

[ordered]@{
    status = 'completed'
    server_sha256 = (Get-DevHash $server)
} | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $RunDir 'result.json')
Write-Host "Completed indexing in: $RunDir"
exit 0
