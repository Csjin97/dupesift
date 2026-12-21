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

$RunDir = [IO.Path]::GetFullPath($RunDir)
$allowedRoots = @((Join-Path $RepoRoot 'test-results'), (Join-Path $RepoRoot 'data/eval'))
$safeRunDir = $false
foreach ($allowedRoot in $allowedRoots) {
    $prefix = [IO.Path]::GetFullPath($allowedRoot).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    if ($RunDir.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { $safeRunDir = $true }
}
if (-not $safeRunDir) {
    throw "RunDir must be under RepoRoot test-results/ or data/eval/: $RunDir"
}

$folderFull = [IO.Path]::GetFullPath($Folder).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
$runDirFull = [IO.Path]::GetFullPath($RunDir).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
if ($folderFull.StartsWith($runDirFull, [StringComparison]::OrdinalIgnoreCase) -or $runDirFull.StartsWith($folderFull, [StringComparison]::OrdinalIgnoreCase)) {
    throw "Folder and RunDir must not overlap: Folder=$Folder, RunDir=$RunDir"
}

$ancestor = $RunDir
while ($ancestor) {
    if ((Test-Path -LiteralPath $ancestor) -and ((Get-Item -LiteralPath $ancestor -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "RunDir and ancestors must not be junctions or symlinks: $ancestor"
    }
    $ancestor = Split-Path -Parent $ancestor
}

$markerFile = Join-Path $RunDir '.dupesift-eval-rundir'
if (Test-Path -LiteralPath $RunDir) {
    if (Get-ChildItem -LiteralPath $RunDir -Force -Recurse -Attributes ReparsePoint) {
        throw 'RunDir internal links must be cleaned by user'
    }
    $items = Get-ChildItem -LiteralPath $RunDir -Force
    if ($items.Count -gt 0) {
        if (-not (Test-Path -LiteralPath $markerFile)) {
            throw "RunDir '$RunDir' exists and is not empty, but lacks ownership marker '.dupesift-eval-rundir'. Refusing to delete."
        }
    }
    Remove-Item -LiteralPath $RunDir -Recurse -Force
}
New-Item -ItemType Directory -Force $RunDir | Out-Null
Set-Content -LiteralPath $markerFile -Value 'dupesift-eval-rundir' -Encoding UTF8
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
