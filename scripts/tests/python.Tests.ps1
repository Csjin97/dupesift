# Python unit tests that no other stage ran (2026-12-11 test review).
#   -Suite distill     scripts/distill/tests (needs the distill requirements: torch, onnx, numpy)
#   -Suite eval-real   scripts/real_datasets/test_ground_truth.py against a freshly built eval_real
param([Parameter(Mandatory)][ValidateSet('distill', 'eval-real')][string]$Suite)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$python = Get-Command python -ErrorAction SilentlyContinue
if (-not $python) { throw 'python not found: these tests cannot be skipped silently' }

Push-Location $repo
try {
    if ($Suite -eq 'distill') {
        & $python.Source -m unittest discover -s scripts/distill/tests -p 'test_*.py'
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        return
    }
    # The scorer under test must be the current source, not a stale target/release binary.
    & cargo build -p dupesift-membench --bin eval_real
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $exe = Join-Path $repo 'target/debug/eval_real'
    if ($env:OS -eq 'Windows_NT') { $exe += '.exe' }
    $saved = $env:DUPESIFT_EVAL_REAL
    $env:DUPESIFT_EVAL_REAL = $exe
    try {
        & $python.Source -m unittest discover -s scripts/real_datasets -p 'test_*.py'
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally { $env:DUPESIFT_EVAL_REAL = $saved }
} finally {
    Pop-Location
}
