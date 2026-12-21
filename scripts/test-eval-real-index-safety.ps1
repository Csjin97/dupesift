# Tests safety guards in eval-real-index.ps1 (refusal without ownership marker, refusal on overlap)
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

$evalScript = Join-Path $PSScriptRoot 'eval-real-index.ps1'
$tempBase = Join-Path $repoRoot 'test-results/eval-real-safety-test'
if (Test-Path $tempBase) {
    Remove-Item -Recurse -Force $tempBase
}
New-Item -ItemType Directory -Force $tempBase | Out-Null

$binDir = Join-Path $tempBase 'bin'
New-Item -ItemType Directory -Force $binDir | Out-Null
Set-Content -LiteralPath (Join-Path $binDir 'dupesift-server.exe') -Value 'mock'

try {
    . (Join-Path $PSScriptRoot 'eval-common.ps1')
    $reason = 'synthetic-final-memory-failure'
    try {
        Assert-EvalFinalMemory -State ([pscustomobject]@{failure_reason=$reason}) -RunDir $tempBase
        throw 'Expected final memory failure'
    } catch {
        if ($_.Exception.Message -ne $reason) { throw }
    }
    $result = Get-Content -Raw (Join-Path $tempBase 'result.json') | ConvertFrom-Json
    if ($result.status -ne 'failed' -or $result.failure_reason -ne $reason) { throw 'Lost final memory failure' }

    # 1. Overlap test: Folder == RunDir
    $folder = Join-Path $tempBase 'dataset'
    New-Item -ItemType Directory -Force $folder | Out-Null
    $failed = $false
    try {
        & $evalScript -Folder $folder -RunDir $folder -BinaryDir $binDir -RepoRoot $repoRoot -TimeoutMinutes 1
    } catch {
        if ($_.Exception.Message -like "*Folder and RunDir must not overlap*") {
            $failed = $true
        } else {
            throw "Unexpected error: $($_.Exception.Message)"
        }
    }
    if (-not $failed) { throw "Expected refusal on Folder == RunDir" }

    # 2. Overlap test: RunDir inside Folder
    $nestedRunDir = Join-Path $folder 'rundir'
    $failed = $false
    try {
        & $evalScript -Folder $folder -RunDir $nestedRunDir -BinaryDir $binDir -RepoRoot $repoRoot -TimeoutMinutes 1
    } catch {
        if ($_.Exception.Message -like "*Folder and RunDir must not overlap*") {
            $failed = $true
        } else {
            throw "Unexpected error: $($_.Exception.Message)"
        }
    }
    if (-not $failed) { throw "Expected refusal on RunDir inside Folder" }

    # 3. Refusal when RunDir exists without ownership marker
    $unownedRunDir = Join-Path $tempBase 'unowned_run'
    New-Item -ItemType Directory -Force $unownedRunDir | Out-Null
    Set-Content -LiteralPath (Join-Path $unownedRunDir 'valuable_data.txt') -Value 'do not delete'
    $failed = $false
    try {
        & $evalScript -Folder $folder -RunDir $unownedRunDir -BinaryDir $binDir -RepoRoot $repoRoot -TimeoutMinutes 1
    } catch {
        if ($_.Exception.Message -like "*lacks ownership marker*") {
            $failed = $true
        } else {
            throw "Unexpected error: $($_.Exception.Message)"
        }
    }
    if (-not $failed) { throw "Expected refusal on unowned non-empty RunDir" }
    if (-not (Test-Path (Join-Path $unownedRunDir 'valuable_data.txt'))) {
        throw "Data was deleted despite refusal!"
    }

    Write-Host "eval-real-index safety refusal tests PASSED"
} finally {
    if (Test-Path $tempBase) {
        Remove-Item -Recurse -Force $tempBase
    }
}
