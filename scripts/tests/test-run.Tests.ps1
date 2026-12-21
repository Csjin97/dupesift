# test-run.ps1의 파싱·판정·보고서 함수만 검사한다(실제 cargo·npm 실행 없음).
# 실행: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/test-run.Tests.ps1
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\test-run.ps1') -LoadFunctionsOnly

$script:failures = 0
function Assert-Equal($actual, $expected, [string]$label) {
    if ("$actual" -ne "$expected") {
        Write-Host "FAIL $label`: expected [$expected] got [$actual]"
        $script:failures++
    } else {
        Write-Host "PASS $label"
    }
}

# --- libtest 출력 파싱: 여러 바이너리의 결과를 합산하고 케이스별 상태를 모은다 ---
$libtest = @'
     Running unittests src/lib.rs (target/debug/deps/demo-1)

running 3 tests
test a::ok_case ... ok
test a::bad_case ... FAILED
test a::slow_case ... ignored, manual
test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 5 filtered out; finished in 0.01s

failures:

---- a::bad_case stdout ----
thread 'a::bad_case' panicked at src/lib.rs:10:5:
boom

     Running tests/it.rs (target/debug/deps/it-2)

running 2 tests
test b::one ... ok
test b::two ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
'@ -split "`r?`n"
$r = ConvertFrom-LibtestOutput $libtest
Assert-Equal $r.Passed 3 'libtest passed summed over binaries'
Assert-Equal $r.Failed 1 'libtest failed'
Assert-Equal $r.Ignored 1 'libtest ignored'
Assert-Equal $r.Filtered 5 'libtest filtered'
Assert-Equal $r.Cases.Count 5 'libtest case count'
Assert-Equal (($r.Cases | Where-Object Status -eq 'failed').Name) 'a::bad_case' 'libtest failed name'
Assert-Equal ((($r.Cases | Where-Object Name -eq 'a::bad_case').Output) -match 'boom') 'True' 'failure output captured'

# --- 판정: 0개 선택은 통과가 아니다 ---
$zero = ConvertFrom-LibtestOutput @('running 0 tests', 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 42 filtered out; finished in 0.00s')
Assert-Equal (Get-StageVerdict -Parsed $zero -ExitCode 0) 'failed-empty' 'zero_selected_is_failure'
Assert-Equal (Get-StageVerdict -Parsed $r -ExitCode 101) 'failed' 'nonzero exit is failure'
$ok = ConvertFrom-LibtestOutput @('running 1 test', 'test x ... ok', 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s')
Assert-Equal (Get-StageVerdict -Parsed $ok -ExitCode 0) 'passed' 'clean pass'
Assert-Equal (Get-StageVerdict -Parsed $ok -ExitCode 0 -TimedOut) 'failed-timeout' 'timeout wins'
# 결과 줄이 하나도 없는데 종료 코드 0(빌드만 하고 끝남 등)도 통과가 아니다.
Assert-Equal (Get-StageVerdict -Parsed (ConvertFrom-LibtestOutput @('Compiling x')) -ExitCode 0) 'failed-empty' 'no result lines is failure'

# --- JUnit XML ---
$junit = [xml](ConvertTo-JUnitXml -StageId 'demo' -Parsed $r -DurationSec 1.5)
Assert-Equal $junit.testsuite.tests '5' 'junit tests attr'
Assert-Equal $junit.testsuite.failures '1' 'junit failures attr'
Assert-Equal $junit.testsuite.skipped '1' 'junit skipped attr'
Assert-Equal (@($junit.testsuite.testcase | Where-Object { $_.failure }).Count) 1 'junit failure element'

# --- JUnit 입력(vitest·Playwright) 요약 ---
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("dupesift-junit-" + [guid]::NewGuid().ToString('N') + '.xml')
@'
<?xml version="1.0"?>
<testsuites><testsuite name="s" tests="3" failures="1" errors="0" skipped="1">
<testcase name="a" classname="f"/><testcase name="b" classname="f"><failure message="x"/></testcase>
<testcase name="c" classname="f"><skipped/></testcase></testsuite></testsuites>
'@ | Set-Content -Encoding utf8 $tmp
$j = ConvertFrom-JUnitFile $tmp
Remove-Item $tmp
Assert-Equal $j.Passed 1 'junit file passed'
Assert-Equal $j.Failed 1 'junit file failed'
Assert-Equal $j.Ignored 1 'junit file skipped'

# --- 보고서: PC별 최신 판정과 같은 커밋의 PC 간 차이 ---
$runs = @(
    [pscustomobject]@{ runId = 'r1'; host = 'pc-a'; sha = 'abc1234'; startedAt = '2026-10-07T10:00:00'; stages = @([pscustomobject]@{ id = 'T2'; verdict = 'passed' }) },
    [pscustomobject]@{ runId = 'r2'; host = 'pc-b'; sha = 'abc1234'; startedAt = '2026-10-07T11:00:00'; stages = @([pscustomobject]@{ id = 'T2'; verdict = 'failed' }) }
)
$md = Format-RunsReport -Runs $runs
Assert-Equal ($md -match 'pc-a') 'True' 'report lists pc-a'
Assert-Equal ($md -match '차이') 'True' 'report flags cross-PC difference on same commit'

# --- 보고서: 같은 커밋·PC에서 단계를 나눠 실행해도 단계가 모두 남고, 미커밋 실행은 따로 표시한다 ---
$split = @(
    [pscustomobject]@{ runId = 's1'; host = 'pc-a'; sha = 'def5678'; dirty = $false; startedAt = '2026-10-07T10:00:00'; stages = @([pscustomobject]@{ id = 't1-core'; verdict = 'passed' }) },
    [pscustomobject]@{ runId = 's2'; host = 'pc-a'; sha = 'def5678'; dirty = $false; startedAt = '2026-10-07T11:00:00'; stages = @([pscustomobject]@{ id = 't3-parser'; verdict = 'failed' }) },
    [pscustomobject]@{ runId = 's3'; host = 'pc-a'; sha = 'def5678'; dirty = $true; startedAt = '2026-10-07T12:00:00'; stages = @([pscustomobject]@{ id = 't1-core'; verdict = 'failed' }) }
)
$md2 = Format-RunsReport -Runs $split
$cleanSection = [regex]::Match($md2, '(?s)### `def5678`\n(.*?)(\n### |\z)').Groups[1].Value
Assert-Equal ($cleanSection -match 't1-core \| passed') 'True' 'split runs keep the earlier stage'
Assert-Equal ($cleanSection -match 't3-parser \| failed') 'True' 'split runs keep the later stage'
Assert-Equal ($md2 -match 'def5678-dirty') 'True' 'dirty runs are labelled separately'

# --- 프로세스 인자: 공백이 있는 경로도 한 인자로 넘어간다 ---
Assert-Equal (ConvertTo-ProcessArgument 'plain') 'plain' 'plain arg untouched'
Assert-Equal (ConvertTo-ProcessArgument 'C:\My Dir\out.xml') '"C:\My Dir\out.xml"' 'spaced arg quoted'
Assert-Equal (ConvertTo-ProcessArgument '--outputFile.junit=C:\a b\x.xml') '"--outputFile.junit=C:\a b\x.xml"' 'spaced option quoted'
Assert-Equal (ConvertTo-ProcessArgument '') '""' 'empty arg kept'

# --- 단계 실행 경계: 외부 프로세스 없이 결과 누락·파싱 실패·실행 실패를 재현한다 ---
$stageTmp = Join-Path ([IO.Path]::GetTempPath()) ("dupesift-stage-" + [guid]::NewGuid().ToString('N'))
$originalInvoke = ${function:Invoke-LoggedProcess}
$originalResolve = ${function:Resolve-StageCommand}
$savedBuildJobs = $env:CARGO_BUILD_JOBS
try {
    $env:CARGO_BUILD_JOBS = '7'
    function Resolve-StageCommand {
        param($StageDef, [string]$StageDir)
        return @{ File = 'mock'; Args = @(); Cwd = $stageTmp; JUnit = (Join-Path $StageDir 'mock.xml') }
    }
    function Invoke-LoggedProcess {
        param($File, $Arguments, $Cwd, $Log, $TimeoutMs, $Priority)
        $script:observedDataDir = $env:DUPESIFT_DATA_DIR
        $script:observedLog = $Log
        Set-Content -Encoding utf8 -Path $Log -Value 'mock run'
        if ($script:mockStageMode -eq 'throw') { throw 'mock start failed' }
        if ($script:mockStageMode -eq 'malformed') {
            Set-Content -Encoding utf8 -Path (Join-Path (Split-Path $Log) 'mock.xml') -Value '<broken'
        }
        return [pscustomobject]@{ ExitCode = 0; TimedOut = $false }
    }
    $mockDefinition = [pscustomobject]@{ id = 'mock-ui'; tier = 'T8'; kind = 'vitest'; args = @(); timeoutMin = 1; description = '자체 검사' }
    $script:mockStageMode = 'missing'
    $record = Invoke-Stage $mockDefinition $stageTmp (Join-Path $stageTmp 'data')
    Assert-Equal $record.verdict 'failed-empty' 'missing JUnit cannot pass'
    foreach ($mode in @('malformed', 'throw')) {
        $script:mockStageMode = $mode
        $record = Invoke-Stage $mockDefinition $stageTmp (Join-Path $stageTmp 'data')
        Assert-Equal $record.verdict 'failed-runner' "$mode is recorded as failure"
        $stored = Get-Content -Raw -Encoding UTF8 (Join-Path $stageTmp 'stages/mock-ui.json') | ConvertFrom-Json
        Assert-Equal $stored.failed 1 "$mode failure persists"
        Assert-Equal $env:CARGO_BUILD_JOBS '7' "$mode restores environment"
    }
    $script:mockStageMode = 'missing'
    $relativeRun = 'test-results/runner-relative-self-check'
    $record = Invoke-Stage $mockDefinition $relativeRun (Join-Path $relativeRun 'data')
    Assert-Equal ([IO.Path]::IsPathRooted($script:observedDataDir)) 'True' 'data path stays absolute across crate working directories'
    Assert-Equal ([IO.Path]::IsPathRooted($script:observedLog)) 'True' 'result path stays absolute across app working directories'
} finally {
    ${function:Invoke-LoggedProcess} = $originalInvoke
    ${function:Resolve-StageCommand} = $originalResolve
    $env:CARGO_BUILD_JOBS = $savedBuildJobs
    # 상대 경로 검사가 test-results 아래 만든 폴더도 지운다(전에는 남아 쌓였다).
    # Invoke-Stage resolves it with GetFullPath (process directory), so resolve it the same way.
    $relativeRunDir = [IO.Path]::GetFullPath('test-results/runner-relative-self-check')
    if (Test-Path -LiteralPath $relativeRunDir) { Remove-Item -LiteralPath $relativeRunDir -Recurse -Force }
    # 이번 검사에서 만든 임시 경로만 정리한다.
    if (Test-Path -LiteralPath $stageTmp) {
        $resolvedTmp = (Resolve-Path -LiteralPath $stageTmp).Path
        $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
        if (-not $resolvedTmp.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase)) { throw 'unexpected temporary path' }
        Remove-Item -LiteralPath $resolvedTmp -Recurse -Force
    }
}

# --- 발행 및 보존: tracked 폴더·미커밋 수정 폴더·정션·미추적 보관 폴더는 삭제되지 않는다 ---
$pruneTestRepo = Join-Path ([IO.Path]::GetTempPath()) ("dupesift-prune-" + [guid]::NewGuid().ToString('N'))
$savedRepoRoot = $script:RepoRoot
try {
    New-Item -ItemType Directory -Force -Path $pruneTestRepo | Out-Null
    & git -C $pruneTestRepo init -q
    & git -C $pruneTestRepo config user.name "Test Runner"
    & git -C $pruneTestRepo config user.email "test@example.com"

    $docRunsDir = Join-Path $pruneTestRepo 'docs/test-runs'
    New-Item -ItemType Directory -Force -Path $docRunsDir | Out-Null

    # 1. git tracked 실행 폴더
    $trackedRun = Join-Path $docRunsDir '20261001-100000-CJS-aaa1111'
    New-Item -ItemType Directory -Force -Path $trackedRun | Out-Null
    [IO.File]::WriteAllText((Join-Path $trackedRun 'summary.json'), '{"runId":"20261001-100000-CJS-aaa1111","startedAt":"2026-10-01T10:00:00","host":"CJS","sha":"aaa1111","stages":[]}', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $trackedRun 'summary.md'), '# summary', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $trackedRun 'run.json'), '{"runId":"20261001-100000-CJS-aaa1111"}', [Text.UTF8Encoding]::new($false))

    # 2. git tracked 이지만 작업 트리에 미커밋 변경(modified)이 있는 폴더
    $modifiedRun = Join-Path $docRunsDir '20261001-090000-CJS-bbb2222'
    New-Item -ItemType Directory -Force -Path $modifiedRun | Out-Null
    [IO.File]::WriteAllText((Join-Path $modifiedRun 'summary.json'), '{"runId":"20261001-090000-CJS-bbb2222","startedAt":"2026-10-01T09:00:00","host":"CJS","sha":"bbb2222","stages":[]}', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $modifiedRun 'summary.md'), '# summary', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $modifiedRun 'run.json'), '{"runId":"20261001-090000-CJS-bbb2222"}', [Text.UTF8Encoding]::new($false))

    & git -C $pruneTestRepo add .
    & git -C $pruneTestRepo commit -m "commit initial test runs" -q

    # modified 상태로 만든다
    [IO.File]::WriteAllText((Join-Path $modifiedRun 'summary.json'), '{"runId":"20261001-090000-CJS-bbb2222","modified":true}', [Text.UTF8Encoding]::new($false))

    # 3. untracked 오래된 실행 폴더(사용자/에이전트가 보관 중인 폴더)
    $untrackedOldRun = Join-Path $docRunsDir '20261001-080000-CJS-ccc3333'
    New-Item -ItemType Directory -Force -Path $untrackedOldRun | Out-Null
    [IO.File]::WriteAllText((Join-Path $untrackedOldRun 'summary.json'), '{"runId":"20261001-080000-CJS-ccc3333","startedAt":"2026-10-01T08:00:00","host":"CJS","sha":"ccc3333","stages":[]}', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $untrackedOldRun 'summary.md'), '# summary', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $untrackedOldRun 'run.json'), '{"runId":"20261001-080000-CJS-ccc3333"}', [Text.UTF8Encoding]::new($false))

    # 4. 정션(ReparsePoint) 및 대상 폴더
    $junctionTarget = Join-Path $pruneTestRepo 'ext-target'
    New-Item -ItemType Directory -Force -Path $junctionTarget | Out-Null
    [IO.File]::WriteAllText((Join-Path $junctionTarget 'data.txt'), 'preserve-me', [Text.UTF8Encoding]::new($false))
    $junctionRun = Join-Path $docRunsDir '20261001-070000-CJS-ddd4444'
    New-Item -ItemType Junction -Path $junctionRun -Target $junctionTarget | Out-Null

    # 5. 새 실행 결과 생성 및 Publish-Summary 호출
    $newRunId = '20261002-120000-CJS-eee5555'
    $newRunResultsDir = Join-Path $pruneTestRepo "test-results/$newRunId"
    New-Item -ItemType Directory -Force -Path $newRunResultsDir | Out-Null
    $newSummaryJson = '{"runId":"' + $newRunId + '","startedAt":"2026-10-02T12:00:00","host":"CJS","sha":"eee5555","stages":[]}'
    [IO.File]::WriteAllText((Join-Path $newRunResultsDir 'summary.json'), $newSummaryJson, [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $newRunResultsDir 'summary.md'), '# new summary', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $newRunResultsDir 'run.json'), ('{"runId":"' + $newRunId + '"}'), [Text.UTF8Encoding]::new($false))

    $script:RepoRoot = $pruneTestRepo
    Publish-Summary -RunDir $newRunResultsDir -RunId $newRunId

    # 검증: 어떤 경우에도 추적 폴더, 수정된 폴더, 정션은 삭제되거나 훼손되지 않는다.
    Assert-Equal (Test-Path $trackedRun) 'True' 'tracked run survives'
    Assert-Equal (Test-Path $modifiedRun) 'True' 'modified run survives'
    Assert-Equal ((Get-Content -Raw -Encoding UTF8 (Join-Path $modifiedRun 'summary.json')) -match 'modified') 'True' 'modified content intact'
    Assert-Equal (Test-Path $junctionRun) 'True' 'junction survives'
    Assert-Equal (Test-Path (Join-Path $junctionTarget 'data.txt')) 'True' 'junction target intact'
    Assert-Equal (Test-Path $untrackedOldRun) 'True' 'untracked old run preserved under least deletion rule'
    Assert-Equal (Test-Path (Join-Path $docRunsDir $newRunId)) 'True' 'new run published'

    # 보고서 검증: 실행 목록 전체가 디스크에 남아있어도 최근 N(3)개만 표에 요약한다.
    $reportText = Get-Content -Raw -Encoding UTF8 (Join-Path $docRunsDir 'README.md')
    Assert-Equal ($reportText -match $newRunId) 'True' 'report contains newest run'
    Assert-Equal ($reportText -match '20261001-100000-CJS-aaa1111') 'True' 'report contains recent run'
    $recentRows = @($reportText -split "`n" | Where-Object { $_ -match '^\| \d{4}-\d{2}-\d{2}' })
    Assert-Equal $recentRows.Count 3 'report limits table to 3 newest runs'
} finally {
    $script:RepoRoot = $savedRepoRoot
    if ($junctionRun -and (Test-Path -LiteralPath $junctionRun)) {
        cmd /c rmdir $junctionRun 2>$null
    }
    if (Test-Path -LiteralPath $pruneTestRepo) {
        Remove-Item -LiteralPath $pruneTestRepo -Recurse -Force
    }
}

# pwsh 7's ConvertFrom-Json yields DateTime for ISO strings; run records must keep the ISO text
# so the report's date column matches on every PowerShell version.
$pwshLike = [pscustomobject]@{ startedAt = [datetime]'2026-10-02T12:00:00'; stages = @([pscustomobject]@{ at = [datetime]'2026-10-02T12:00:05' }) }
$normalized = ConvertTo-StringDates $pwshLike
Assert-Equal $normalized.startedAt '2026-10-02T12:00:00' 'DateTime startedAt normalized to ISO text'
Assert-Equal $normalized.stages[0].at '2026-10-02T12:00:05' 'nested DateTime normalized to ISO text'
$dateRows = @((Format-RunsReport -Runs @($normalized) -MaxRuns 3) -split "`n" | Where-Object { $_ -match '^\| \d{4}-\d{2}-\d{2}' })
Assert-Equal $dateRows.Count 1 'normalized run renders a date-prefixed row'

# --- Playwright 단계 전 준비 대기 (Wait-PlaywrightPreconditions) ---
$nonPw = Wait-PlaywrightPreconditions -StageDef ([pscustomobject]@{ kind = 'vitest' })
Assert-Equal $nonPw.Waited 'False' 'non-playwright does not wait'
Assert-Equal $nonPw.Reason 'not-playwright' 'non-playwright reason'

$settledPw = Wait-PlaywrightPreconditions -StageDef ([pscustomobject]@{ kind = 'playwright' }) -CheckCpu { 10.0 } -CheckProcesses { @() }
Assert-Equal $settledPw.Waited 'False' 'playwright with idle cpu does not wait'
Assert-Equal $settledPw.Reason 'already settled' 'playwright already settled reason'
Assert-Equal $settledPw.Succeeded 'True' 'playwright already settled succeeds'

$script:procCalls = 0
$lingeringPw = Wait-PlaywrightPreconditions -StageDef ([pscustomobject]@{ kind = 'playwright' }) -CheckCpu { 10.0 } `
    -CheckProcesses { $script:procCalls++; if ($script:procCalls -eq 1) { @([pscustomobject]@{ ProcessName = 'vitest' }) } else { @() } } `
    -SleepFn { }
Assert-Equal $lingeringPw.Waited 'True' 'waits for lingering process'
Assert-Equal ($lingeringPw.Reason -match 'lingering processes') 'True' 'reason mentions lingering'
Assert-Equal $lingeringPw.Succeeded 'True' 'succeeds after lingering process exits'

$script:cpuCalls = 0
$cpuPw = Wait-PlaywrightPreconditions -StageDef ([pscustomobject]@{ kind = 'playwright' }) -CpuThreshold 25 `
    -CheckCpu { $script:cpuCalls++; if ($script:cpuCalls -eq 1) { 80.0 } else { 15.0 } } `
    -CheckProcesses { @() } `
    -SleepFn { }
Assert-Equal $cpuPw.Waited 'True' 'waits for high cpu'
Assert-Equal ($cpuPw.Reason -match 'drop below 25%') 'True' 'reason mentions cpu drop'
Assert-Equal $cpuPw.Succeeded 'True' 'succeeds after cpu drops'

$timeoutPw = Wait-PlaywrightPreconditions -StageDef ([pscustomobject]@{ kind = 'playwright' }) -TimeoutSec 1 `
    -CheckCpu { 90.0 } -CheckProcesses { @() } -SleepFn { Start-Sleep -Milliseconds 1100 }
Assert-Equal $timeoutPw.Waited 'True' 'timeout cap waited'
Assert-Equal ($timeoutPw.Reason -match 'reached timeout cap') 'True' 'reason mentions timeout cap'
Assert-Equal $timeoutPw.Succeeded 'False' 'timeout cap fails'

# --- FFmpeg pin state: the runner's own verified bundle is pinned, another directory is explicit ---
$savedFfmpegDir = $env:DUPESIFT_FFMPEG_DIR
$pinDir = Join-Path ([IO.Path]::GetTempPath()) 'dupesift-pin-check'
try {
    $script:VerifiedFfmpegBundle = [IO.Path]::GetFullPath($pinDir)
    $env:DUPESIFT_FFMPEG_DIR = $pinDir
    Assert-Equal (Get-FfmpegPinState) 'pinned' 'runner-verified bundle reports pinned'
    $env:DUPESIFT_FFMPEG_DIR = Join-Path $pinDir 'other'
    Assert-Equal (Get-FfmpegPinState) 'explicit-dir' 'a different directory stays explicit'
    $script:VerifiedFfmpegBundle = $null
    $env:DUPESIFT_FFMPEG_DIR = $pinDir
    Assert-Equal (Get-FfmpegPinState) 'explicit-dir' 'an explicit choice without verification stays explicit'
    # The runner's chosen bundle wins over the shell variable and is never written back to it.
    $script:StageFfmpegDir = Join-Path $pinDir 'runner'
    Assert-Equal (Get-FfmpegDir) $script:StageFfmpegDir 'runner-chosen bundle is used for stages'
    Assert-Equal $env:DUPESIFT_FFMPEG_DIR $pinDir 'shell DUPESIFT_FFMPEG_DIR is left as the caller set it'
} finally {
    $script:VerifiedFfmpegBundle = $null
    $script:StageFfmpegDir = $null
    if ($null -ne $savedFfmpegDir) { $env:DUPESIFT_FFMPEG_DIR = $savedFfmpegDir } else { Remove-Item Env:DUPESIFT_FFMPEG_DIR -ErrorAction SilentlyContinue }
}

# --- A mistyped stage next to a valid one is rejected, not silently dropped ---
$psExe = (Get-Process -Id $PID).Path
& $psExe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot '..\test-run.ps1') -Stage 't0-runner,t0-runner-typo' *> $null
Assert-Equal $LASTEXITCODE 2 'unknown stage id exits 2'

if ($script:failures) { Write-Host "$script:failures check(s) failed"; exit 1 }
Write-Host 'all runner self-checks passed'
# The last child above exits 2 on purpose. GitHub's pwsh step ends with `exit $LASTEXITCODE`,
# so without an explicit exit the step fails even though every check passed.
exit 0
