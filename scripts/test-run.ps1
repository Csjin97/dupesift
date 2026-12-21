# 테스트를 단계별로 하나씩, 낮은 우선순위와 자원 상한을 걸어 실행하고 결과를 파일로 남긴다.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Stage T2
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Resume test-results/<실행 ID>
#
# 단계 정의는 scripts/test-stages.json. 상세 로그·JUnit은 test-results/<실행 ID>/(git 제외),
# 요약(summary.json·summary.md·run.json)은 docs/test-runs/<실행 ID>/에 복사해 커밋으로 공유한다.
[CmdletBinding()]
param(
    # 단계 id 또는 tier(T0..T9). 비우면 manual이 아닌 모든 단계.
    [string[]]$Stage = @(),
    [string]$ResultsRoot = '',
    [string]$Resume = '',
    [string]$StagesFile = '',
    [string]$EnvironmentConfig = '',
    [switch]$StopOnFailure,
    [switch]$IncludeManual,
    [switch]$NoPublish,
    [switch]$Audit,
    [ValidateRange(64, 65536)]
    [int]$MemoryLimitMB = 6144,
    [ValidateRange(1, 100)]
    [int]$MemoryWarningPercent = 75,
    [switch]$LoadFunctionsOnly
)

$ErrorActionPreference = 'Stop'
$script:RepoRoot = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'eval-priority.ps1')
# Path/provenance helpers and Read-DevJson (no workload runs on load).
. (Join-Path $PSScriptRoot 'dev-env-common.ps1')

# 모든 단계에 거는 기본 상한. 단계 env가 덮어쓴다.
$script:DefaultEnv = [ordered]@{
    CARGO_BUILD_JOBS   = '1'
    RUST_TEST_THREADS  = '1'
    RAYON_NUM_THREADS  = '1'
    RUST_BACKTRACE     = '1'
}

# ---------------------------------------------------------------------------
# 파싱·판정 (자체 검사 대상: scripts/tests/test-run.Tests.ps1)
# ---------------------------------------------------------------------------

function ConvertFrom-LibtestOutput {
    param([string[]]$Lines)
    $result = [pscustomobject]@{
        Passed = 0; Failed = 0; Ignored = 0; Filtered = 0; ResultLines = 0
        Cases  = New-Object System.Collections.Generic.List[object]
    }
    $byName = @{}
    $current = $null
    $buffer = $null
    foreach ($line in $Lines) {
        if ($null -eq $line) { continue }
        if ($line -match '^test (.+?) \.\.\. (ok|FAILED|ignored)(?:, (.*))?$') {
            $status = switch ($matches[2]) { 'ok' { 'passed' } 'FAILED' { 'failed' } default { 'ignored' } }
            $case = [pscustomobject]@{ Name = $matches[1]; Status = $status; Reason = $matches[3]; Output = '' }
            $result.Cases.Add($case)
            $byName[$case.Name] = $case
            continue
        }
        if ($line -match '^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out') {
            $result.Passed += [int]$matches[1]
            $result.Failed += [int]$matches[2]
            $result.Ignored += [int]$matches[3]
            $result.Filtered += [int]$matches[5]
            $result.ResultLines++
            if ($current) { $current.Output = ($buffer -join "`n"); $current = $null }
            continue
        }
        if ($line -match '^---- (.+?) std(?:out|err) ----$') {
            if ($current) { $current.Output = ($buffer -join "`n") }
            $current = $byName[$matches[1]]
            $buffer = New-Object System.Collections.Generic.List[string]
            continue
        }
        if ($current) {
            if ($line -match '^failures:$') { $current.Output = ($buffer -join "`n"); $current = $null; continue }
            $buffer.Add($line)
        }
    }
    if ($current) { $current.Output = ($buffer -join "`n") }
    return $result
}

function ConvertFrom-JUnitFile {
    param([string]$Path)
    $xml = [xml](Get-Content -Raw -Encoding UTF8 $Path)
    $result = [pscustomobject]@{
        Passed = 0; Failed = 0; Ignored = 0; Filtered = 0; ResultLines = 0
        Cases  = New-Object System.Collections.Generic.List[object]
    }
    foreach ($tc in $xml.SelectNodes('//testcase')) {
        $status = 'passed'
        $output = ''
        if ($tc.SelectSingleNode('failure') -or $tc.SelectSingleNode('error')) {
            $status = 'failed'
            $node = $tc.SelectSingleNode('failure')
            if (-not $node) { $node = $tc.SelectSingleNode('error') }
            $output = "$($node.GetAttribute('message'))`n$($node.InnerText)"
        } elseif ($tc.SelectSingleNode('skipped')) {
            $status = 'ignored'
        }
        $name = $tc.GetAttribute('name')
        $class = $tc.GetAttribute('classname')
        if ($class) { $name = "$class :: $name" }
        $result.Cases.Add([pscustomobject]@{ Name = $name; Status = $status; Reason = ''; Output = $output })
        switch ($status) { 'passed' { $result.Passed++ } 'failed' { $result.Failed++ } default { $result.Ignored++ } }
    }
    $result.ResultLines = 1
    return $result
}

function Get-StageVerdict {
    param($Parsed, [int]$ExitCode, [switch]$TimedOut)
    if ($TimedOut) { return 'failed-timeout' }
    if ($ExitCode -ne 0) { return 'failed' }
    # 실행된 테스트가 0개면(필터 오타, feature 누락, 빌드만 함) 통과로 보지 않는다.
    if ($Parsed.ResultLines -eq 0 -or ($Parsed.Passed + $Parsed.Failed) -eq 0) { return 'failed-empty' }
    if ($Parsed.Failed -gt 0) { return 'failed' }
    return 'passed'
}

function ConvertTo-XmlText([string]$Text) {
    if ($null -eq $Text) { return '' }
    # XML 1.0에서 허용하지 않는 제어 문자를 지운다(로그의 ANSI 색 등).
    $clean = [regex]::Replace($Text, '[\x00-\x08\x0B\x0C\x0E-\x1F]', '')
    return [System.Security.SecurityElement]::Escape($clean)
}

function ConvertTo-JUnitXml {
    param([string]$StageId, $Parsed, [double]$DurationSec)
    $sb = New-Object System.Text.StringBuilder
    $total = $Parsed.Cases.Count
    $failed = @($Parsed.Cases | Where-Object Status -eq 'failed').Count
    $skipped = @($Parsed.Cases | Where-Object Status -eq 'ignored').Count
    [void]$sb.AppendLine('<?xml version="1.0" encoding="UTF-8"?>')
    [void]$sb.AppendLine(('<testsuite name="{0}" tests="{1}" failures="{2}" errors="0" skipped="{3}" time="{4}">' -f `
        (ConvertTo-XmlText $StageId), $total, $failed, $skipped, $DurationSec.ToString([Globalization.CultureInfo]::InvariantCulture)))
    foreach ($case in $Parsed.Cases) {
        $name = ConvertTo-XmlText $case.Name
        if ($case.Status -eq 'failed') {
            [void]$sb.AppendLine(('  <testcase name="{0}" classname="{1}"><failure message="failed">{2}</failure></testcase>' -f $name, (ConvertTo-XmlText $StageId), (ConvertTo-XmlText $case.Output)))
        } elseif ($case.Status -eq 'ignored') {
            [void]$sb.AppendLine(('  <testcase name="{0}" classname="{1}"><skipped message="{2}"/></testcase>' -f $name, (ConvertTo-XmlText $StageId), (ConvertTo-XmlText $case.Reason)))
        } else {
            [void]$sb.AppendLine(('  <testcase name="{0}" classname="{1}"/>' -f $name, (ConvertTo-XmlText $StageId)))
        }
    }
    [void]$sb.AppendLine('</testsuite>')
    return $sb.ToString()
}

# ---------------------------------------------------------------------------
# 보고서
# ---------------------------------------------------------------------------

function Format-RunsReport {
    param(
        [object[]]$Runs,
        [int]$MaxRuns = $script:KeepPublishedRuns
    )
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add('# 테스트 실행 기록')
    $lines.Add('')
    $lines.Add(('`scripts/test-report.ps1`이 `docs/test-runs/*/summary.json`에서 만든다. 보고서는 최근 실행 {0}개만 요약·비교한다(디스크 기록은 삭제하지 않으며 이전 기록은 git 이력과 폴더에 보존). 상세 로그는 실행한 PC의 `test-results/<실행 ID>/`에 있다.' -f $MaxRuns))
    $lines.Add('')
    $lines.Add('## 최근 실행')
    $lines.Add('')
    $lines.Add('| 시작 | PC | 커밋 | 통과 | 실패 | 미실행 | 요약 |')
    $lines.Add('| --- | --- | --- | --- | --- | --- | --- |')
    $sortedAll = @($Runs | Sort-Object -Property startedAt -Descending)
    $sorted = if ($MaxRuns -gt 0) { @($sortedAll | Select-Object -First $MaxRuns) } else { $sortedAll }
    foreach ($run in $sorted) {
        $passed = @($run.stages | Where-Object { $_.verdict -eq 'passed' }).Count
        $notRun = @($run.stages | Where-Object { $_.verdict -eq 'not-run' }).Count
        $failed = @($run.stages).Count - $passed - $notRun
        $lines.Add(('| {0} | {1} | `{2}` | {3} | {4} | {5} | [summary]({6}/summary.md) |' -f $run.startedAt, $run.host, (Get-RunCommitLabel $run), $passed, $failed, $notRun, $run.runId))
    }
    $lines.Add('')
    $lines.Add('## 커밋별 PC 비교')
    # 같은 커밋(작업 트리 변경 여부 포함)마다, PC·단계별로 가장 최근 판정을 보인다. 단계를 나눠
    # 여러 번 실행해도 앞선 실행의 단계가 표에서 사라지지 않는다.
    foreach ($group in ($sorted | Group-Object -Property { Get-RunCommitLabel $_ })) {
        $runs = @($group.Group | Sort-Object -Property startedAt -Descending)
        $hostNames = @($runs | ForEach-Object { $_.host } | Select-Object -Unique)
        $stageIds = @($runs | ForEach-Object { $_.stages } | ForEach-Object { $_.id } | Select-Object -Unique)
        $lines.Add('')
        $lines.Add("### ``$($group.Name)``")
        $lines.Add('')
        $lines.Add('| 단계 | ' + ($hostNames -join ' | ') + ' | 비고 |')
        $lines.Add('| --- | ' + (($hostNames | ForEach-Object { '---' }) -join ' | ') + ' | --- |')
        foreach ($sid in $stageIds) {
            $cells = @()
            $verdicts = @()
            foreach ($h in $hostNames) {
                $latest = @($runs | Where-Object { $_.host -eq $h } | ForEach-Object {
                        $_.stages | Where-Object { $_.id -eq $sid -and $_.verdict -ne 'not-run' }
                    } | Select-Object -First 1)
                if ($latest.Count -eq 0) { $cells += '—' } else { $cells += $latest[0].verdict; $verdicts += $latest[0].verdict }
            }
            $note = ''
            if (@($verdicts | Select-Object -Unique).Count -gt 1) { $note = '차이' }
            $lines.Add("| $sid | " + ($cells -join ' | ') + " | $note |")
        }
    }
    return ($lines -join "`n") + "`n"
}

function Get-RunCommitLabel($Run) {
    # 미커밋 변경이 있는 작업 트리에서 돈 기록은 커밋만으로 재현되지 않으므로 표시한다.
    if ($Run.PSObject.Properties['dirty'] -and $Run.dirty) { return "$($Run.sha)-dirty" }
    return "$($Run.sha)"
}

function Write-RunsReport {
    param(
        [string]$RunsDir,
        [int]$MaxRuns = $script:KeepPublishedRuns
    )
    if (-not (Test-Path $RunsDir)) { return }
    $runs = @(Get-ChildItem -Path $RunsDir -Directory | ForEach-Object {
            $file = Join-Path $_.FullName 'summary.json'
            if (Test-Path $file) { Read-DevJson $file }
        })
    $md = Format-RunsReport -Runs $runs -MaxRuns $MaxRuns
    [IO.File]::WriteAllText((Join-Path $RunsDir 'README.md'), $md, [Text.UTF8Encoding]::new($false))
}

# ---------------------------------------------------------------------------
# 환경·실행
# ---------------------------------------------------------------------------

function Invoke-Quiet([string]$File, [string[]]$Arguments) {
    # 5.1에서 Stop이면 네이티브 명령의 stderr 경고 한 줄이 예외가 되어 결과를 통째로 잃는다.
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $File @Arguments 2>$null | Out-String
        return $out.Trim()
    } catch {
        return ''
    }
}

# The bundle the entry point verified for this run. It is handed to each stage through its own
# environment plan instead of the shell's $env:, so it never leaks into the caller's session.
function Get-FfmpegDir {
    if ($script:StageFfmpegDir) { return $script:StageFfmpegDir }
    return $env:DUPESIFT_FFMPEG_DIR
}

function Get-FfmpegExe {
    $dir = Get-FfmpegDir
    if (-not $dir) {
        $platform = 'linux-x86_64'
        if ($IsWindows -or $env:OS -eq 'Windows_NT') { $platform = 'windows-x86_64' }
        $dir = Join-Path $script:RepoRoot "vendor/ffmpeg/$platform"
    }
    $exe = Join-Path $dir 'ffmpeg'
    if ($env:OS -eq 'Windows_NT') { $exe += '.exe' }
    if (Test-Path $exe) { return $exe }
    return $null
}

function Get-TextHash([string]$Text) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        return (($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes([string]$Text)) | ForEach-Object { $_.ToString('x2') }) -join '')
    } finally { $sha.Dispose() }
}

function Get-FfmpegPinState {
    # 실행이 MANIFEST에 고정한 번들로 돌았는지. fetch-ffmpeg.ps1이 쓰는 stamp와 MANIFEST의 sha256을 비교한다.
    $dir = Get-FfmpegDir
    if ($dir) {
        # Pinned when the runner chose the bundle Assert-DevFfmpeg verified against MANIFEST;
        # before 2026-11-18 every run reported explicit-dir because of that assignment.
        if ($script:VerifiedFfmpegBundle -and
            [IO.Path]::GetFullPath($dir) -eq $script:VerifiedFfmpegBundle) { return 'pinned' }
        return 'explicit-dir'
    }
    $platform = 'linux-x86_64'
    if ($env:OS -eq 'Windows_NT') { $platform = 'windows-x86_64' }
    $stamp = Join-Path $script:RepoRoot "vendor/ffmpeg/$platform/.archive-sha256"
    $manifest = Join-Path $script:RepoRoot 'vendor/ffmpeg/MANIFEST.toml'
    if (-not (Test-Path (Join-Path $script:RepoRoot "vendor/ffmpeg/$platform"))) { return 'missing' }
    if (-not (Test-Path $stamp) -or -not (Test-Path $manifest)) { return 'unpinned' }
    $text = Get-Content -Raw -Encoding UTF8 $manifest
    $section = [regex]::Match($text, "\[ffmpeg\.platforms\.$([regex]::Escape($platform))\](?s)(.*?)(\n\[|\z)").Groups[1].Value
    $expected = [regex]::Match($section, '(?m)^\s*\w*sha256\s*=\s*"([0-9A-Fa-f]{64})"').Groups[1].Value.ToUpperInvariant()
    $actual = (Get-Content -Raw $stamp).Trim().ToUpperInvariant()
    if ($expected -and $actual -eq $expected) { return 'pinned' }
    return 'unpinned'
}

function Get-RunEnvironment {
    $git = [ordered]@{
        sha     = Invoke-Quiet 'git' @('-C', $script:RepoRoot, 'rev-parse', 'HEAD')
        branch  = Invoke-Quiet 'git' @('-C', $script:RepoRoot, 'rev-parse', '--abbrev-ref', 'HEAD')
        changed = @((Invoke-Quiet 'git' @('-C', $script:RepoRoot, 'status', '--porcelain', '--', '.', ':(exclude)docs/test-runs')) -split "`n" | Where-Object { $_ }).Count
        # 같은 커밋 위의 다른 미커밋 변경을 구분한다(-Resume 비교용).
        # 실행기가 게시하는 docs/test-runs는 빼야 같은 트리에서 -Resume할 수 있다.
        treeHash = Get-TextHash ((Invoke-Quiet 'git' @('-C', $script:RepoRoot, 'status', '--porcelain', '--', '.', ':(exclude)docs/test-runs')) + (Invoke-Quiet 'git' @('-C', $script:RepoRoot, 'diff', 'HEAD', '--', '.', ':(exclude)docs/test-runs')))
    }
    $cpu = ''
    $cores = [Environment]::ProcessorCount
    $ramGb = ''
    $os = [Environment]::OSVersion.VersionString
    if ($env:OS -eq 'Windows_NT') {
        try {
            $proc = Get-CimInstance Win32_Processor | Select-Object -First 1
            $cpu = $proc.Name.Trim()
            $ramGb = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1)
            $os = (Get-CimInstance Win32_OperatingSystem).Caption + ' ' + (Get-CimInstance Win32_OperatingSystem).Version
        } catch { }
    } elseif (Test-Path /proc/cpuinfo) {
        $cpu = ((Get-Content /proc/cpuinfo | Where-Object { $_ -like 'model name*' } | Select-Object -First 1) -split ':', 2)[1].Trim()
    }
    $ffmpeg = Get-FfmpegExe
    $ffmpegVersion = ''
    if ($ffmpeg) { $ffmpegVersion = (((Invoke-Quiet $ffmpeg @('-hide_banner', '-version')) -split "`n")[0]).Trim() }
    return [ordered]@{
        host     = [Environment]::MachineName
        os       = $os
        cpu      = $cpu
        cores    = $cores
        ramGb    = $ramGb
        rustc    = (Invoke-Quiet 'rustc' @('-vV')) -replace "`r", ''
        node     = Invoke-Quiet 'node' @('-v')
        ffmpeg   = $ffmpegVersion
        ffmpegPin = Get-FfmpegPinState
        git      = $git
        defaults = $script:DefaultEnv
    }
}

function Get-HeavyProcesses {
    # 다른 무거운 빌드·테스트가 돌고 있으면 시작하지 않는다(개발 PC 정지 이력).
    $names = @('cargo', 'rustc', 'link', 'MSBuild', 'ld', 'lld-link')
    $found = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $names -contains $_.ProcessName })
    if ($env:OS -eq 'Windows_NT') {
        try {
            $found += @(Get-CimInstance Win32_Process -Filter "Name = 'node.exe'" | Where-Object { $_.CommandLine -match 'vitest|playwright|vite' })
        } catch { }
    }
    return $found
}

function Get-SystemCpuUsage {
    if ($env:OS -eq 'Windows_NT') {
        try {
            # Cycle-based utility (what Task Manager shows). Time-sampled sources (LoadPercentage,
            # % Processor Time, GetSystemTimes) read 31-37% while the CPU was ~76% busy (2026-11-13).
            $avg = (Get-Counter '\Processor Information(_Total)\% Processor Utility' -SampleInterval 2 -MaxSamples 1 -ErrorAction Stop).CounterSamples[0].CookedValue
            if ($null -ne $avg) { return [math]::Min(100.0, [double]$avg) }
        } catch { }
    } elseif (Test-Path /proc/stat) {
        try {
            $line = (Get-Content /proc/loadavg -ErrorAction SilentlyContinue | Select-Object -First 1)
            if ($line -match '^(\d+\.?\d*)') { return [math]::Min(100.0, [double]$matches[1] / [Environment]::ProcessorCount * 100) }
        } catch { }
    }
    return 0.0
}

function Get-LingeringTestProcesses {
    $names = @('cargo', 'rustc', 'link', 'MSBuild', 'ld', 'lld-link')
    $found = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $names -contains $_.ProcessName })
    if ($env:OS -eq 'Windows_NT') {
        try {
            $found += @(Get-CimInstance Win32_Process -Filter "Name = 'node.exe'" -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -match 'vitest' })
        } catch { }
    }
    return $found
}

function Wait-PlaywrightPreconditions {
    param(
        $StageDef,
        [int]$CpuThreshold = 25,
        [int]$TimeoutSec = 30,
        [scriptblock]$CheckCpu = $null,
        [scriptblock]$CheckProcesses = $null,
        [scriptblock]$SleepFn = $null
    )

    if ($StageDef.kind -ne 'playwright') {
        return [pscustomobject]@{
            Waited      = $false
            DurationSec = 0.0
            Reason      = 'not-playwright'
            Succeeded   = $true
            LogMessage  = ''
        }
    }

    if ($null -eq $CheckCpu) { $CheckCpu = ${function:Get-SystemCpuUsage} }
    if ($null -eq $CheckProcesses) { $CheckProcesses = ${function:Get-LingeringTestProcesses} }
    if ($null -eq $SleepFn) { $SleepFn = { param($ms) Start-Sleep -Milliseconds $ms } }

    $sw = [Diagnostics.Stopwatch]::StartNew()
    $waited = $false
    $reason = ''
    $lastCpu = 0.0
    $lastProcCount = 0

    while ($sw.Elapsed.TotalSeconds -lt $TimeoutSec) {
        $procs = @()
        if ($null -ne $CheckProcesses) {
            $procs = @(& $CheckProcesses)
        }
        $lastProcCount = $procs.Count
        if ($lastProcCount -gt 0) {
            $waited = $true
            $procNames = ($procs | ForEach-Object { if ($_.ProcessName) { $_.ProcessName } elseif ($_.Name) { $_.Name } else { 'proc' } }) -join ', '
            $reason = "waiting for lingering processes to exit ($procNames)"
            & $SleepFn 500
            continue
        }

        $cpu = 0.0
        if ($null -ne $CheckCpu) {
            $cpu = [double](& $CheckCpu)
        }
        $lastCpu = $cpu
        if ($cpu -gt $CpuThreshold) {
            $waited = $true
            $reason = "waiting for CPU to drop below ${CpuThreshold}% (current: ${cpu}%)"
            & $SleepFn 500
            continue
        }

        break
    }

    $sw.Stop()
    $durationSec = [math]::Round($sw.Elapsed.TotalSeconds, 1)

    $finalSuccess = ($lastProcCount -eq 0 -and $lastCpu -le $CpuThreshold)
    if (-not $finalSuccess -and $waited) {
        $reason += " (reached timeout cap of ${TimeoutSec}s)"
    }

    $msg = "[pre-stage] playwright readiness: waited $(if ($waited) { ${durationSec} } else { 0 })s, reason: $(if ($waited) { $reason } else { 'already settled' }), cpu=${lastCpu}%, lingering=${lastProcCount}"

    return [pscustomobject]@{
        Waited      = $waited
        DurationSec = if ($waited) { $durationSec } else { 0.0 }
        Reason      = if ($waited) { $reason } else { 'already settled' }
        Succeeded   = $finalSuccess
        FinalCpu    = $lastCpu
        Lingering   = $lastProcCount
        LogMessage  = $msg
    }
}

function Resolve-StageCommand {
    param($StageDef, [string]$StageDir)
    $kind = $StageDef.kind
    $stageArgs = @($StageDef.args)
    $workDir = $script:RepoRoot
    if ($StageDef.cwd) { $workDir = Join-Path $script:RepoRoot $StageDef.cwd }
    $junitOut = $null
    switch ($kind) {
        'cargo' { return @{ File = 'cargo'; Args = $stageArgs; Cwd = $workDir; JUnit = $null } }
        'vitest' {
            $junitOut = Join-Path $StageDir "$($StageDef.id).vitest.xml"
            $cmd = @('/c', 'npx', 'vitest', 'run') + $stageArgs + @('--reporter=default', '--reporter=junit', "--outputFile.junit=$junitOut")
            return @{ File = 'cmd.exe'; Args = $cmd; Cwd = $workDir; JUnit = $junitOut }
        }
        'playwright' {
            $junitOut = Join-Path $StageDir "$($StageDef.id).e2e.xml"
            $script:SavedPlaywrightJunit = $env:PLAYWRIGHT_JUNIT_OUTPUT_NAME
            $env:PLAYWRIGHT_JUNIT_OUTPUT_NAME = $junitOut
            $cmd = @('/c', 'npx', 'playwright', 'test') + $stageArgs + @('--reporter=list,junit')
            return @{ File = 'cmd.exe'; Args = $cmd; Cwd = $workDir; JUnit = $junitOut }
        }
        'script' {
            return @{ File = 'powershell'; Args = (@('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File') + $stageArgs); Cwd = $workDir; JUnit = $null }
        }
        'npm' {
            return @{ File = 'cmd.exe'; Args = (@('/c', 'npm') + $stageArgs); Cwd = $workDir; JUnit = $null }
        }
        default { throw "unknown stage kind '$kind' in stage $($StageDef.id)" }
    }
}

function ConvertTo-ProcessArgument([string]$Arg) {
    # Start-Process는 인자 배열을 공백으로 이어 붙이기만 한다. 공백·따옴표가 있으면 감싼다.
    if ($Arg -eq '') { return '""' }
    if ($Arg -notmatch '[\s"]') { return $Arg }
    return '"' + ($Arg -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
}

function Invoke-LoggedProcess {
    param([string]$File, [string[]]$Arguments, [string]$Cwd, [string]$Log, [int]$TimeoutMs, [string]$Priority,
        [long]$MemoryLimitMB = $MemoryLimitMB, [int]$MemoryWarningPercent = $MemoryWarningPercent)
    $argLine = (@($Arguments) | ForEach-Object { ConvertTo-ProcessArgument $_ }) -join ' '
    $limited = Start-LimitedProcess -File $File -Arguments $argLine -Cwd $Cwd -Log $Log -MemoryLimitMB $MemoryLimitMB -Priority $Priority
    $proc = $limited.Process
    $job = $limited.Job
    $timedOut = $false
    $reason = ''
    $watch = [Diagnostics.Stopwatch]::StartNew()
    try {
        do {
            $ended = $proc.WaitForExit(1000)
            $state = Write-JobMemoryState -Job $job -Path "$Log.memory.json" -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent
            if ($state.failure_reason) { $reason = $state.failure_reason; break }
            if ($watch.ElapsedMilliseconds -ge $TimeoutMs -and -not $ended) { $timedOut = $true; $reason = 'timeout'; break }
        } while (-not $ended)
        if ($reason) {
            [void][dupesiftEvalPriority]::TerminateJobObject($job, 1)
            [void]$proc.WaitForExit(30000)
        }
        $exitCode = if ($proc.HasExited) { $proc.ExitCode } else { -1 }
        if ($reason -and $exitCode -eq 0) { $exitCode = -1 }
    } finally {
        try {
            $state = Write-JobMemoryState -Job $job -Path "$Log.memory.json" -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent -FailureReason $reason
            if ($state.failure_reason -and $exitCode -eq 0) { $exitCode = -1 }
        } finally {
            [dupesiftEvalPriority]::Close($job)
            $proc.Dispose()
        }
        # Descendants killed by the job close release the inherited stderr handle asynchronously; retry instead of failing the run.
        if (Test-Path "$Log.stderr") {
            for ($try = 1; ; $try++) {
                try { $lines = Get-Content -Encoding UTF8 -ErrorAction Stop "$Log.stderr"; Remove-Item -ErrorAction Stop "$Log.stderr"; $lines | Add-Content -Encoding utf8 $Log; break }
                catch { if ($try -ge 20) { Add-Content -Encoding utf8 $Log "stderr merge failed: $($_.Exception.Message)"; break }; Start-Sleep -Milliseconds 500 }
            }
        }
        if ($state.failure_reason) { Add-Content -Encoding utf8 $Log ("Job failure: " + ($state | ConvertTo-Json -Compress)) }
    }
    return [pscustomobject]@{ ExitCode = $exitCode; TimedOut = $timedOut; Memory = $state }
}

function Invoke-Stage {
    param($StageDef, [string]$RunDir, [string]$DataDir)
    # 자식의 crate/app 작업 디렉터리에서도 같은 결과·데이터 경로를 사용한다.
    $RunDir = [IO.Path]::GetFullPath($RunDir)
    $DataDir = [IO.Path]::GetFullPath($DataDir)
    $stageDir = Join-Path $RunDir 'stages'
    New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
    $id = $StageDef.id
    $log = Join-Path $stageDir "$id.log"

    # 단계 env: 기본 상한 → 단계 지정값. 끝나면 원래 값으로 되돌린다.
    $envPlan = [ordered]@{}
    foreach ($k in $script:DefaultEnv.Keys) { $envPlan[$k] = $script:DefaultEnv[$k] }
    $envPlan['DUPESIFT_DATA_DIR'] = $DataDir
    # 테스트 임시 파일(tempfile·GetTempPath·Playwright)을 C: 시스템 임시 폴더가 아니라 결과 폴더
    # 아래 단계별 폴더로 모으고, 단계가 끝나면 지운다(AGENTS.md 임시 파일 격리).
    $stageTemp = Join-Path $RunDir (Join-Path 'tmp' $id)
    New-Item -ItemType Directory -Force -Path $stageTemp | Out-Null
    foreach ($k in 'TEMP', 'TMP', 'TMPDIR') { $envPlan[$k] = $stageTemp }
    if ($StageDef.env) { foreach ($p in $StageDef.env.PSObject.Properties) { $envPlan[$p.Name] = [string]$p.Value } }
    if (@($StageDef.requires) -contains 'ffmpeg') {
        $envPlan['DUPESIFT_REQUIRE_FFMPEG'] = '1'
        $pin = Get-FfmpegPinState
        if ($pin -ne 'pinned') { Write-Host "  경고: MANIFEST에 고정한 FFmpeg 번들이 아니다($pin). 결과를 핀 검증으로 보지 않는다." }
        $exe = Get-FfmpegExe
        if ($exe) { $envPlan['DUPESIFT_FFMPEG_DIR'] = (Split-Path -Parent $exe) }
        # Staged precise assets (scripts/fetch-precise-assets.ps1) must be found: a broken lookup
        # would otherwise skip the real-model tests as "not staged".
        $platform = 'linux-x86_64'
        if ($IsWindows -or $env:OS -eq 'Windows_NT') { $platform = 'windows-x86_64' }
        $runtimeStaged = @(Get-ChildItem (Join-Path $script:RepoRoot "vendor/onnxruntime/$platform") -File -Filter '*onnxruntime*' -ErrorAction SilentlyContinue).Count -gt 0
        $modelStaged = @(Get-ChildItem (Join-Path $script:RepoRoot 'vendor/models') -File -Filter '*.onnx' -ErrorAction SilentlyContinue).Count -gt 0
        if ($runtimeStaged -and $modelStaged) { $envPlan['DUPESIFT_REQUIRE_PRECISE'] = '1' }
    }
    $saved = @{}
    foreach ($k in $envPlan.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $envPlan[$k]) }

    $started = Get-Date
    $timedOut = $false
    $exitCode = -1
    $command = $null
    $run = $null
    $build = $null
    try {
        if ((@($StageDef.requires) -contains 'ffmpeg') -and -not (Get-FfmpegExe)) {
            "FFmpeg가 없어 이 단계를 실행할 수 없다(DUPESIFT_FFMPEG_DIR 또는 vendor/ffmpeg 확인)." | Set-Content -Encoding utf8 $log
            $verdict = 'failed-missing-ffmpeg'
            $parsed = ConvertFrom-LibtestOutput @()
        } else {
            $command = Resolve-StageCommand -StageDef $StageDef -StageDir $stageDir
            if ($command.JUnit -and (Test-Path $command.JUnit)) { Remove-Item -Force $command.JUnit }
            # 기본은 Idle(컴파일이 PC를 멈추게 하지 않게). 브라우저처럼 시간 제한이 있는 단계는
            # 단계 정의의 priority(예: BelowNormal)로 굶지 않게 한다. 자식 프로세스는 이 값을 물려받는다.
            $priority = 'Idle'
            if ($StageDef.PSObject.Properties['priority'] -and $StageDef.priority) { $priority = $StageDef.priority }
            $limitMs = [int]([double]$StageDef.timeoutMin * 60000)
            if ($limitMs -le 0) { $limitMs = 30 * 60000 }
            $buildFailed = $null
            if ($StageDef.kind -eq 'cargo' -and @($StageDef.args)[0] -eq 'test') {
                # 첫 빌드는 느린 PC에서 오래 걸린다. 테스트 시간 제한과 섞이지 않게 빌드만 먼저 따로 잰다.
                $cargoArgs = @($StageDef.args)
                $sep = [array]::IndexOf($cargoArgs, '--')
                if ($sep -ge 0) { $cargoArgs = $cargoArgs[0..($sep - 1)] }
                $buildMs = 120 * 60000
                if ($StageDef.PSObject.Properties['buildTimeoutMin'] -and $StageDef.buildTimeoutMin) { $buildMs = [int]([double]$StageDef.buildTimeoutMin * 60000) }
                $build = Invoke-LoggedProcess -File 'cargo' -Arguments ($cargoArgs + @('--no-run')) -Cwd $command.Cwd `
                    -Log (Join-Path $stageDir "$id.build.log") -TimeoutMs $buildMs -Priority 'Idle'
                if ($build.TimedOut) { $buildFailed = 'failed-build-timeout' }
                elseif ($build.ExitCode -ne 0) { $buildFailed = 'failed-build' }
            }
            $settle = $null
            if ($StageDef.kind -eq 'playwright') {
                $settle = Wait-PlaywrightPreconditions -StageDef $StageDef
                if ($settle.Waited) {
                    Write-Host "  (대기 $($settle.DurationSec)초: $($settle.Reason))"
                }
            }
            if ($buildFailed) {
                Get-Content -Encoding UTF8 (Join-Path $stageDir "$id.build.log") | Set-Content -Encoding utf8 $log
                $run = $build
            } else {
                $run = Invoke-LoggedProcess -File $command.File -Arguments $command.Args -Cwd $command.Cwd `
                    -Log $log -TimeoutMs $limitMs -Priority $priority
                if ($settle -and $settle.LogMessage) {
                    $existing = if (Test-Path $log) { Get-Content -Raw -Encoding UTF8 $log } else { '' }
                    [IO.File]::WriteAllText($log, ($settle.LogMessage + "`n" + $existing), [Text.UTF8Encoding]::new($false))
                }
            }
            $exitCode = $run.ExitCode
            $timedOut = $run.TimedOut
            if ($command.JUnit -and (Test-Path $command.JUnit)) {
                try { $parsed = ConvertFrom-JUnitFile $command.JUnit } catch {
                    if (-not $timedOut) { throw }
                    # A run killed at the time or memory limit can leave a cut-off XML file; the
                    # timeout stays the verdict instead of becoming failed-runner.
                    $parsed = ConvertFrom-LibtestOutput @()
                }
            } elseif ($command.JUnit) {
                # 테스트 실행기는 종료 코드 외에 실제 실행 건수도 확인해야 한다.
                $parsed = ConvertFrom-LibtestOutput @()
            } elseif ($StageDef.kind -eq 'cargo' -and -not $StageDef.exitCodeOnly) {
                $parsed = ConvertFrom-LibtestOutput (Get-Content -Encoding UTF8 $log)
            } else {
                # 결과 파일을 남기지 않는 검사(스크립트·타입 검사)는 종료 코드 하나를 한 건으로 센다.
                $parsed = ConvertFrom-LibtestOutput @()
                $parsed.ResultLines = 1
                if ($exitCode -eq 0) { $parsed.Passed = 1 } else { $parsed.Failed = 1 }
                $parsed.Cases.Add([pscustomobject]@{ Name = $id; Status = $(if ($exitCode -eq 0) { 'passed' } else { 'failed' }); Reason = ''; Output = '' })
            }
            $verdict = Get-StageVerdict -Parsed $parsed -ExitCode $exitCode -TimedOut:$timedOut
            if ($buildFailed) {
                # 빌드 실패도 요약·JUnit에 실패 한 건으로 남긴다(테스트 결과가 0건이라 그대로면 실패가 안 보인다).
                $parsed.Failed++
                $parsed.Cases.Add([pscustomobject]@{ Name = "$id (build)"; Status = 'failed'; Reason = ''; Output = '' })
                $verdict = $buildFailed
            }
        }
    } catch {
        # 시작 실패·잘못된 결과 파일도 단계 실패로 보존하고 환경 복구를 계속한다.
        $failureText = $_.Exception.Message
        $verdict = 'failed-runner'
        $exitCode = -1
        $parsed = ConvertFrom-LibtestOutput @()
        $parsed.Failed = 1
        $parsed.Cases.Add([pscustomobject]@{ Name = "$id (runner)"; Status = 'failed'; Reason = ''; Output = $failureText })
        Add-Content -Encoding utf8 -Path $log -Value $failureText
    } finally {
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
        if ($StageDef.kind -eq 'playwright') { $env:PLAYWRIGHT_JUNIT_OUTPUT_NAME = $script:SavedPlaywrightJunit }
        $leftover = @(Get-ChildItem -LiteralPath $stageTemp -Force -ErrorAction SilentlyContinue)
        if ($leftover.Count) { Write-Host "  참고: 단계 임시 폴더에 남은 항목 $($leftover.Count)개를 지운다." }
        Remove-Item -LiteralPath $stageTemp -Recurse -Force -ErrorAction SilentlyContinue
    }
    $duration = ((Get-Date) - $started).TotalSeconds
    if ($StageDef.kind -eq 'cargo' -or $verdict -eq 'failed-missing-ffmpeg') {
        [IO.File]::WriteAllText((Join-Path $stageDir "$id.junit.xml"), (ConvertTo-JUnitXml -StageId $id -Parsed $parsed -DurationSec $duration), [Text.UTF8Encoding]::new($false))
    }
    $record = [ordered]@{
        id              = $id
        tier            = $StageDef.tier
        description     = $StageDef.description
        verdict         = $verdict
        exitCode        = $exitCode
        memory          = $(if ($run) { $run.Memory } else { $null })
        buildMemory     = $(if ($build) { $build.Memory } else { $null })
        preStageWaitSec = $(if ($settle) { $settle.DurationSec } else { 0.0 })
        preStageReason  = $(if ($settle -and $settle.Waited) { $settle.Reason } else { $null })
        timedOut        = $timedOut
        durationSec     = [math]::Round($duration, 1)
        passed          = $parsed.Passed
        failed          = $parsed.Failed
        ignored         = $parsed.Ignored
        filtered        = $parsed.Filtered
        failedTests     = @($parsed.Cases | Where-Object Status -eq 'failed' | ForEach-Object { $_.Name })
        command         = $(if ($command) { "$($command.File) $($command.Args -join ' ')" } else { '' })
        env             = $envPlan
        log             = "stages/$id.log"
    }
    # 단계마다 즉시 기록한다. PC가 멈춰도 여기까지의 결과는 남는다.
    [IO.File]::WriteAllText((Join-Path $stageDir "$id.json"), ($record | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
    return [pscustomobject]$record
}

function Write-Summary {
    param([string]$RunDir, $RunInfo, [object[]]$Records)
    $summary = [ordered]@{
        runId     = $RunInfo.runId
        host      = $RunInfo.environment.host
        sha       = $RunInfo.environment.git.sha.Substring(0, [Math]::Min(7, $RunInfo.environment.git.sha.Length))
        dirty     = ($RunInfo.environment.git.changed -gt 0)
        startedAt = $RunInfo.startedAt
        endedAt   = (Get-Date).ToString('s')
        stages    = @($Records | ForEach-Object {
            $stageObj = [ordered]@{
                id = $_.id; tier = $_.tier; verdict = $_.verdict; passed = $_.passed; failed = $_.failed; ignored = $_.ignored; durationSec = $_.durationSec; failedTests = $_.failedTests
            }
            if ($_.PSObject.Properties['preStageWaitSec'] -and $_.preStageWaitSec -gt 0) {
                $stageObj['preStageWaitSec'] = $_.preStageWaitSec
                $stageObj['preStageReason'] = $_.preStageReason
            }
            $stageObj
        })
    }
    [IO.File]::WriteAllText((Join-Path $RunDir 'summary.json'), ($summary | ConvertTo-Json -Depth 6), [Text.UTF8Encoding]::new($false))

    $env = $RunInfo.environment
    $md = New-Object System.Collections.Generic.List[string]
    $md.Add("# 테스트 실행 $($summary.runId)")
    $md.Add('')
    $md.Add("- PC: $($env.host) / $($env.os) / $($env.cpu) ($($env.cores) 코어, RAM $($env.ramGb) GB)")
    $md.Add("- 커밋: ``$($env.git.sha)`` ($($env.git.branch)), 작업 트리 변경 $($env.git.changed)개")
    $md.Add("- rustc: $((($env.rustc -split "`n") | Where-Object { $_ -like 'release:*' }) -join '') / node: $($env.node) / FFmpeg: $($env.ffmpeg) ($($env.ffmpegPin))")
    $md.Add("- 시작 $($summary.startedAt), 끝 $($summary.endedAt)")
    $md.Add('')
    $md.Add('| 단계 | tier | 판정 | 통과 | 실패 | 무시 | 소요(초) |')
    $md.Add('| --- | --- | --- | --- | --- | --- | --- |')
    foreach ($r in $Records) { $md.Add("| $($r.id) | $($r.tier) | $($r.verdict) | $($r.passed) | $($r.failed) | $($r.ignored) | $($r.durationSec) |") }
    $waitedStages = @($Records | Where-Object { $_.PSObject.Properties['preStageWaitSec'] -and $_.preStageWaitSec -gt 0 })
    if ($waitedStages.Count) {
        $md.Add('')
        $md.Add('## 단계 전 대기')
        foreach ($w in $waitedStages) {
            $md.Add("- $($w.id): $($w.preStageWaitSec)초 대기 ($($w.preStageReason))")
        }
    }
    $failedRecords = @($Records | Where-Object { $_.verdict -ne 'passed' -and $_.verdict -ne 'not-run' })
    if ($failedRecords.Count) {
        $md.Add('')
        $md.Add('## 실패')
        foreach ($r in $failedRecords) {
            $md.Add('')
            $md.Add("### $($r.id) — $($r.verdict)")
            foreach ($t in $r.failedTests) { $md.Add("- ``$t``") }
            $md.Add("- 로그: ``test-results/$($summary.runId)/$($r.log)``(실행한 PC)")
        }
    }
    [IO.File]::WriteAllText((Join-Path $RunDir 'summary.md'), (($md -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))
}

# docs/test-runs 보고서에 표시하는 최근 실행 기록 수.
$script:KeepPublishedRuns = 3

function Publish-Summary {
    param([string]$RunDir, [string]$RunId)
    $target = Join-Path $script:RepoRoot "docs/test-runs/$RunId"
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    foreach ($f in @('summary.json', 'summary.md', 'run.json')) {
        Copy-Item -Force (Join-Path $RunDir $f) (Join-Path $target $f)
    }
    # 디스크 폴더는 삭제하지 않고 보존한다(최소 삭제 원칙: 추적 파일·타 에이전트 커밋·사용자 보관 폴더 보호).
    # 보고서 생성 시 최근 N개만 추려 요약·비교한다.
    Write-RunsReport -RunsDir (Join-Path $script:RepoRoot 'docs/test-runs')
}

function Invoke-Audit {
    param([object[]]$Stages)
    # 각 test target이 어떤 단계의 cargo 인자로도 선택되지 않으면 "고아"다.
    $json = & cargo metadata --no-deps --format-version 1 --manifest-path (Join-Path $script:RepoRoot 'Cargo.toml')
    if ($LASTEXITCODE -ne 0 -or -not $json) {
        Write-Host "cargo metadata 실패(종료 코드 $LASTEXITCODE). 감사를 통과로 보지 않는다."
        return 2
    }
    $meta = $json | ConvertFrom-Json
    if (-not $meta.packages) { Write-Host 'cargo metadata에 패키지가 없다.'; return 2 }
    $orphans = @()
    foreach ($pkg in $meta.packages) {
        # Only stages that run tests: a clippy or build stage naming the package covers nothing.
        $pkgStages = @($Stages | Where-Object { $_.kind -eq 'cargo' -and @($_.args)[0] -eq 'test' -and (@($_.args) -join ' ') -match "(^| )-p $([regex]::Escape($pkg.name))( |$)" })
        $hasLib = @($pkg.targets | Where-Object { @($_.kind) -contains 'lib' }).Count -gt 0
        foreach ($t in $pkg.targets) {
            $kinds = @($t.kind)
            # 실행 파일은 단위 테스트가 있을 때만 감사한다(측정용 bin 다수는 테스트가 없다).
            # Without a lib target the bin owns its whole src tree, so tests in its submodules count too.
            $binFiles = @()
            if ($kinds -contains 'bin' -and (Test-Path $t.src_path)) {
                $binFiles = @($t.src_path)
                if (-not $hasLib) { $binFiles = @(Get-ChildItem -Recurse -File -Filter *.rs (Split-Path -Parent $t.src_path) | ForEach-Object { $_.FullName }) }
            }
            $isTestedBin = @($binFiles | Where-Object { (Get-Content -Raw $_) -match '#\[(cfg\(test\)|test)\]' }).Count -gt 0
            if (-not ($kinds -contains 'test' -or $kinds -contains 'lib' -or $isTestedBin)) { continue }
            $covered = $false
            foreach ($s in $pkgStages) {
                $a = ' ' + (@($s.args) -join ' ') + ' '
                $hasTargetFilter = $a -match ' --(test|lib|tests|bin|bins) '
                $features = @($t.'required-features' | Where-Object { $_ })
                $featuresOk = $true
                foreach ($f in $features) { if ($a -notmatch "--features[ =][^ ]*$([regex]::Escape($f))" -and $a -notmatch '--all-features') { $featuresOk = $false } }
                if (-not $featuresOk) { continue }
                if (-not $hasTargetFilter) { $covered = $true; break }
                if ($kinds -contains 'lib' -and $a -match ' --lib ') { $covered = $true; break }
                if ($kinds -contains 'test' -and ($a -match " --test $([regex]::Escape($t.name)) " -or $a -match ' --tests ')) { $covered = $true; break }
                if ($isTestedBin -and ($a -match ' --bins ' -or $a -match " --bin $([regex]::Escape($t.name)) ")) { $covered = $true; break }
            }
            if (-not $covered) { $orphans += "$($pkg.name) :: $($t.name) ($($kinds -join ','))" }
        }
    }
    # Script, harness and Python test files: covered when a stage names the file, or names a stage
    # script whose text names the file's folder (harness.Tests.ps1, python.Tests.ps1).
    $scriptArgs = @($Stages | ForEach-Object { @($_.args) } | Where-Object { $_ -match '\.(ps1|mjs|py)$' } | ForEach-Object { $_.Replace('\', '/') })
    $scriptTexts = @($scriptArgs | ForEach-Object { $p = Join-Path $script:RepoRoot $_; if (Test-Path $p) { (Get-Content -Raw $p).Replace('\', '/') } })
    $testFiles = @(& git -C $script:RepoRoot ls-files | Where-Object { $_ -match '(\.Tests\.ps1|\.test\.mjs)$|(^|/)test_[^/]*\.py$' -and $_ -notmatch '^(app|\.claude|\.agents)/' })
    foreach ($f in $testFiles) {
        $dir = ($f -replace '/[^/]+$', '')
        $named = $scriptArgs -contains $f
        # A .Tests.ps1 must be a stage itself; folder mentions (scripts/tests) are too broad for it.
        $viaScript = $f -notmatch '\.Tests\.ps1$' -and @($scriptTexts | Where-Object { $_.Contains($dir) }).Count -gt 0
        if (-not ($named -or $viaScript)) { $orphans += "$f (script test)" }
    }
    if ($orphans.Count) {
        Write-Host '어느 단계에도 속하지 않은 test target:'
        $orphans | ForEach-Object { Write-Host "  $_" }
        return 1
    }
    Write-Host '모든 test target이 단계에 속한다.'
    return 0
}

if ($LoadFunctionsOnly) { return }

# ---------------------------------------------------------------------------
# 진입점
# ---------------------------------------------------------------------------

if (-not $StagesFile) { $StagesFile = Join-Path $PSScriptRoot 'test-stages.json' }
# 5.1의 ConvertFrom-Json은 최상위 배열을 한 객체로 내보내므로 변수에 받은 뒤 펼친다.
$stagesJson = Get-Content -Raw -Encoding UTF8 $StagesFile | ConvertFrom-Json
$allStages = @($stagesJson)
if ($Audit) { exit (Invoke-Audit -Stages $allStages) }
# -File로 부르면 'a,b'가 문자열 하나로 들어온다.
$Stage = @($Stage | ForEach-Object { $_ -split ',' } | Where-Object { $_ })

$selected = @($allStages | Where-Object {
        if ($Stage.Count -eq 0) { return $true }
        return ($Stage -contains $_.id) -or ($Stage -contains $_.tier)
    })
if ($selected.Count -eq 0) { Write-Host "선택된 단계가 없다: $($Stage -join ', ')"; exit 2 }
# A mistyped id next to a valid one must not be dropped silently and still exit 0.
$unknown = @($Stage | Where-Object { $token = $_; -not @($allStages | Where-Object { $_.id -eq $token -or $_.tier -eq $token }).Count })
if ($unknown.Count) { Write-Host "알 수 없는 단계: $($unknown -join ', ')"; exit 2 }

# One shared resolver for optional read-only inputs; selected stages decide prerequisites.
$devContext = Get-DevContext -Workspace $script:RepoRoot -Config $EnvironmentConfig
Assert-DevTarget $devContext | Out-Null
if (@($selected | Where-Object { @($_.requires) -contains 'ffmpeg' }).Count) {
    $bundle = $devContext.Ffmpeg
    if ($env:DUPESIFT_FFMPEG_DIR) {
        # Existing explicitly selected rendering bundles can differ from the product pin.
        $bundle = $env:DUPESIFT_FFMPEG_DIR
        Assert-DevNoLinks $bundle
        foreach ($name in @('ffmpeg.exe','ffprobe.exe')) { if (-not (Test-Path (Join-Path $bundle $name))) { throw 'Explicit FFmpeg directory is incomplete.' } }
    } else {
        Assert-DevFfmpeg $devContext $bundle | Out-Null
        # The runner hands the verified product bundle to the tests through the same variable an
        # explicit choice uses; remember it so the pin state reports this run as pinned.
        $script:VerifiedFfmpegBundle = [IO.Path]::GetFullPath($bundle)
    }
    $script:StageFfmpegDir = $bundle
}

$heavy = @(Get-HeavyProcesses)
if ($heavy.Count) {
    Write-Host '다른 빌드·테스트 프로세스가 실행 중이라 시작하지 않는다:'
    $heavy | ForEach-Object { Write-Host "  $($_.ProcessName) $($_.Id) $($_.Name)" }
    exit 2
}

if (-not $ResultsRoot) { $ResultsRoot = $env:DUPESIFT_TEST_RESULTS_ROOT }
if (-not $ResultsRoot) { $ResultsRoot = Join-Path $script:RepoRoot 'test-results' }
Assert-DevOwnedPath $devContext (Join-Path ([IO.Path]::GetFullPath($ResultsRoot)) '.ownership-probe')
if ($Resume) { Assert-DevOwnedPath $devContext ([IO.Path]::GetFullPath($Resume)) }

$environment = Get-RunEnvironment
$done = @{}
if ($Resume) {
    $runDir = (Resolve-Path $Resume).Path
    $runInfo = Read-DevJson (Join-Path $runDir 'run.json')
    $treeChanged = $runInfo.environment.git.PSObject.Properties['treeHash'] -and $runInfo.environment.git.treeHash -ne $environment.git.treeHash
    if ($treeChanged) {
        Write-Host '재개 거부: 같은 커밋이지만 미커밋 변경이 실행 당시와 다르다.'
        exit 2
    }
    if ($runInfo.environment.git.sha -ne $environment.git.sha) {
        Write-Host "재개 거부: 실행 당시 커밋($($runInfo.environment.git.sha))과 지금 커밋($($environment.git.sha))이 다르다."
        exit 2
    }
    Get-ChildItem (Join-Path $runDir 'stages') -Filter '*.json' -ErrorAction SilentlyContinue | ForEach-Object {
        $rec = Read-DevJson $_.FullName
        if ($rec.verdict -eq 'passed') { $done[$rec.id] = $rec }
    }
} else {
    $sha7 = $environment.git.sha.Substring(0, [Math]::Min(7, $environment.git.sha.Length))
    $dirty = ''
    if ($environment.git.changed -gt 0) { $dirty = '-dirty' }
    $runId = '{0}-{1}-{2}{3}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), $environment.host, $sha7, $dirty
    $runDir = Join-Path $ResultsRoot $runId
    New-Item -ItemType Directory -Force -Path $runDir | Out-Null
    $runInfo = [pscustomobject]@{
        runId       = $runId
        startedAt   = (Get-Date).ToString('s')
        arguments   = [ordered]@{ stage = $Stage; includeManual = [bool]$IncludeManual; stopOnFailure = [bool]$StopOnFailure }
        environment = $environment
    }
    [IO.File]::WriteAllText((Join-Path $runDir 'run.json'), ($runInfo | ConvertTo-Json -Depth 6), [Text.UTF8Encoding]::new($false))
}
$dataDir = Join-Path $runDir 'data'
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
Write-Host "결과 폴더: $runDir"

$records = New-Object System.Collections.Generic.List[object]
$stop = $false
foreach ($s in $selected) {
    if ($done.ContainsKey($s.id)) { $records.Add($done[$s.id]); Write-Host "[건너뜀·이미 통과] $($s.id)"; continue }
    $explicit = ($Stage -contains $s.id) -or ($Stage -contains $s.tier)
    if ($stop -or ((@($s.requires) -contains 'manual') -and -not $IncludeManual -and -not $explicit)) {
        $rec = [pscustomobject]@{ id = $s.id; tier = $s.tier; verdict = 'not-run'; passed = 0; failed = 0; ignored = 0; durationSec = 0; failedTests = @(); log = '' }
        $records.Add($rec)
        Write-Host "[미실행] $($s.id)"
        continue
    }
    Write-Host "[실행] $($s.id) — $($s.description)"
    $rec = Invoke-Stage -StageDef $s -RunDir $runDir -DataDir $dataDir
    $records.Add($rec)
    Write-Host ("  → {0}: 통과 {1}, 실패 {2}, 무시 {3}, {4}초" -f $rec.verdict, $rec.passed, $rec.failed, $rec.ignored, $rec.durationSec)
    if ($StopOnFailure -and $rec.verdict -ne 'passed') { $stop = $true }
}

Write-Summary -RunDir $runDir -RunInfo $runInfo -Records $records
if (-not $NoPublish) { Publish-Summary -RunDir $runDir -RunId $runInfo.runId }
Write-Host "요약: $(Join-Path $runDir 'summary.md')"
$bad = @($records | Where-Object { $_.verdict -ne 'passed' -and $_.verdict -ne 'not-run' })
if (@($records | Where-Object { $_.verdict -ne 'not-run' }).Count -eq 0) {
    Write-Host '실행된 단계가 없다. 통과로 보지 않는다.'
    exit 2
}
if ($bad.Count) { exit 1 }
exit 0
