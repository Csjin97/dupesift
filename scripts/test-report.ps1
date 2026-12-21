# docs/test-runs/*/summary.json에서 docs/test-runs/README.md(PC·커밋별 비교표)를 다시 만든다.
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-report.ps1
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'test-run.ps1') -LoadFunctionsOnly
Write-RunsReport -RunsDir (Join-Path $script:RepoRoot 'docs/test-runs')
