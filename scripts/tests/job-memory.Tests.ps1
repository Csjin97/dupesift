$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
. (Join-Path $repo 'scripts/test-run.ps1') -LoadFunctionsOnly
$root = Join-Path $repo ('test-results/job-memory-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $root | Out-Null
$payload = Join-Path $root 'allocate.ps1'
@'
$ErrorActionPreference = 'Stop'
$items = New-Object 'System.Collections.Generic.List[byte[]]'
while ($true) {
    $items.Add((New-Object byte[] (4MB)))
    Start-Sleep -Milliseconds 100
}
'@ | Set-Content -Encoding utf8 $payload
$run = Invoke-LoggedProcess -File powershell -Arguments @('-NoProfile','-File',$payload) -Cwd $repo -Log (Join-Path $root 'allocation.log') -TimeoutMs 30000 -Priority Idle -MemoryLimitMB 160 -MemoryWarningPercent 60
if ($run.ExitCode -eq 0 -or $run.TimedOut) { throw '메모리 초과를 제한 시간 전에 실패로 판정하지 못함' }
$state = Get-Content -Raw -Encoding utf8 (Join-Path $root 'allocation.log.memory.json') | ConvertFrom-Json
if ($state.failure_reason -notmatch 'memory' -or $state.peak_committed_bytes -le 0) { throw '메모리 실패 원인과 peak 기록 누락' }
Write-Host "PASS: 작은 상한에서 종료·기록 ($root)"

# 경고선 전에 큰 할당을 시도하는 자식도 부모와 같은 Job 상한에 걸린다.
$childPayload = Join-Path $root 'hard.ps1'
@'
$ErrorActionPreference = 'Stop'
try { $memory = New-Object byte[] (256MB) } catch {}
Start-Sleep -Seconds 20
'@ | Set-Content -Encoding utf8 $childPayload
$parentPayload = Join-Path $root 'parent.ps1'
@'
param($Child, $PidPath)
$p = Start-Process powershell -ArgumentList @('-NoProfile','-File',$Child) -PassThru -WindowStyle Hidden
$p.Id | Set-Content $PidPath
Start-Sleep -Seconds 20
'@ | Set-Content -Encoding utf8 $parentPayload
$pidPath = Join-Path $root 'child.pid'
$run = Invoke-LoggedProcess -File powershell -Arguments @('-NoProfile','-File',$parentPayload,$childPayload,$pidPath) -Cwd $repo -Log (Join-Path $root 'hard.log') -TimeoutMs 15000 -Priority BelowNormal -MemoryLimitMB 160 -MemoryWarningPercent 100
$state = Get-Content -Raw -Encoding utf8 (Join-Path $root 'hard.log.memory.json') | ConvertFrom-Json
if ($run.ExitCode -eq 0 -or $run.TimedOut -or $state.failure_reason -ne 'memory-hard-limit') { throw '자식의 Job 메모리 상한 초과 통지 누락' }
$childId = [int](Get-Content $pidPath)
if (Get-Process -Id $childId -ErrorAction SilentlyContinue) { throw '자식 프로세스를 종료하지 못함' }
Write-Host 'PASS: 자식 상속·hard limit 초과 통지·전체 Job 종료'

# 상태 기록이 실패해도 Job이 열려 프로세스를 남겨서는 안 된다.
$sleepPayload = Join-Path $root 'sleep.ps1'
@'
param($PidPath)
$PID | Set-Content $PidPath
Start-Sleep -Seconds 20
'@ | Set-Content -Encoding utf8 $sleepPayload
$sleepPid = Join-Path $root 'sleep.pid'
$log = Join-Path $root 'locked.log'
$lock = [IO.File]::Open("$log.memory.json", [IO.FileMode]::Create, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
$recordFailed = $false
try {
    try {
        $null = Invoke-LoggedProcess -File powershell -Arguments @('-NoProfile','-File',$sleepPayload,$sleepPid) -Cwd $repo -Log $log -TimeoutMs 10000 -Priority Idle -MemoryLimitMB 160
    } catch { $recordFailed = $true }
    if (-not $recordFailed) { throw '상태 파일 배타 잠금 실패가 전파되지 않음' }
    $sleepId = [int](Get-Content $sleepPid)
    Start-Sleep -Milliseconds 300
    if (Get-Process -Id $sleepId -ErrorAction SilentlyContinue) { throw '상태 기록 실패 뒤 Job 프로세스가 남음' }
    Write-Host 'PASS: 상태 기록 실패에도 Job 종료'
} finally {
    $lock.Dispose()
    if (Test-Path $sleepPid) { Stop-Process -Id ([int](Get-Content $sleepPid)) -Force -ErrorAction SilentlyContinue }
}
