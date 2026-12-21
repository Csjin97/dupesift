# 하네스 스킬 동기화와 훅 판정 테스트를 실행한다(컴파일 없음).
# 실행: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/harness.Tests.ps1
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

# 테스트가 만드는 임시 git 저장소·폴더(os.tmpdir())를 C: 시스템 임시 폴더에 두지 않는다(AGENTS.md).
# test-run.ps1은 이미 단계별 D: 폴더로 TEMP를 돌리므로, 시스템 드라이브를 가리킬 때(직접 실행)만 바꾼다.
$ownTemp = $null
$savedTemp = @{}
if ([IO.Path]::GetPathRoot([IO.Path]::GetTempPath()) -eq [IO.Path]::GetPathRoot($env:SystemRoot)) {
    $ownTemp = Join-Path $repoRoot ('test-results\_tmp\harness-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $ownTemp | Out-Null
    foreach ($k in 'TEMP', 'TMP', 'TMPDIR') { $savedTemp[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $ownTemp) }
}

Push-Location $repoRoot
try {
    & node harness/sync.mjs --check
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    # Every harness test file, the same set CI globs (harness/*.test.mjs harness/hooks/*.test.mjs).
    $tests = @('harness', 'harness/hooks' | ForEach-Object {
            Get-ChildItem -Path (Join-Path $repoRoot $_) -Filter '*.test.mjs' | Sort-Object Name | ForEach-Object { $_.FullName }
        })
    & node --test @tests
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
    if ($ownTemp) {
        foreach ($k in $savedTemp.Keys) { [Environment]::SetEnvironmentVariable($k, $savedTemp[$k]) }
        Remove-Item -LiteralPath $ownTemp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
