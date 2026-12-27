# Shared helper functions for eval-index.ps1, eval-real-index.ps1, and measure_g1_grid.ps1
# Contains: Wait-EvalReady, Test-EvalMemory, Invoke-Rpc, Initialize-EvalRunDir

# One run-folder guard for both evaluation runners: the folder must sit under test-results/ or
# data/eval/, must not overlap the input folder, has no links on its path or inside, and is only
# deleted when it is empty or carries the ownership marker this function writes. Messages start
# with "RunDir" so callers and tests can tell a refusal from other failures.
function Initialize-EvalRunDir([string]$RunDir, [string]$InputFolder, [string]$RepoRoot) {
    $RunDir = [IO.Path]::GetFullPath($RunDir)
    $safe = $false
    foreach ($root in @((Join-Path $RepoRoot 'test-results'), (Join-Path $RepoRoot 'data/eval'))) {
        $prefix = [IO.Path]::GetFullPath($root).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
        if ($RunDir.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { $safe = $true }
    }
    if (-not $safe) { throw "RunDir must be a dedicated folder under RepoRoot test-results/ or data/eval/: $RunDir" }
    $inputPrefix = [IO.Path]::GetFullPath($InputFolder).TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    $runPrefix = $RunDir.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    if ($inputPrefix.StartsWith($runPrefix, [StringComparison]::OrdinalIgnoreCase) -or $runPrefix.StartsWith($inputPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "RunDir: Folder and RunDir must not overlap: Folder=$InputFolder, RunDir=$RunDir"
    }
    $ancestor = $RunDir
    while ($ancestor) {
        if ((Test-Path -LiteralPath $ancestor) -and ((Get-Item -LiteralPath $ancestor -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "RunDir and ancestors must not be junctions or symlinks: $ancestor"
        }
        $ancestor = Split-Path -Parent $ancestor
    }
    $marker = Join-Path $RunDir '.dupesift-eval-rundir'
    if (Test-Path -LiteralPath $RunDir) {
        if (Get-ChildItem -LiteralPath $RunDir -Force -Recurse -Attributes ReparsePoint) {
            throw 'RunDir internal links must be cleaned by user'
        }
        if (@(Get-ChildItem -LiteralPath $RunDir -Force).Count -gt 0 -and -not (Test-Path -LiteralPath $marker)) {
            throw "RunDir '$RunDir' exists and is not empty, but lacks ownership marker '.dupesift-eval-rundir'. Refusing to delete."
        }
        Remove-Item -LiteralPath $RunDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force $RunDir | Out-Null
    Set-Content -LiteralPath $marker -Value 'dupesift-eval-rundir' -Encoding UTF8
    return $RunDir
}

function Enter-EvalPrecise(
    [switch]$Precise,
    [ValidateSet('exact', 'ivf', 'auto')][string]$PreciseBackend = 'exact',
    [ValidateRange(0, 128)][int]$PreciseSessions = 0,
    [Parameter(Mandatory = $true)][string]$RunDir,
    [Parameter(Mandatory = $true)][string]$RepoRoot
) {
    $state = [pscustomobject]@{
        enabled = [bool]$Precise
        backend = $PreciseBackend
        sessions = $PreciseSessions
        previous_model_dir = $env:DUPESIFT_MODEL_DIR
        previous_onnxruntime_dir = $env:DUPESIFT_ONNXRUNTIME_DIR
        previous_eval = $env:DUPESIFT_PRECISE_EVAL
    }
    if (-not $Precise) { return $state }
    try {
        $modelSource = if ($env:DUPESIFT_MODEL_DIR) { $env:DUPESIFT_MODEL_DIR } else { Join-Path $RepoRoot 'vendor/models' }
        $stagedModels = Join-Path $RunDir 'precise-models'
        New-Item -ItemType Directory -Force $stagedModels | Out-Null

        $selectedModelJson = Join-Path $modelSource 'model.json'
        if (-not (Test-Path -LiteralPath $selectedModelJson -PathType Leaf)) {
            $repoModelJson = Join-Path $RepoRoot 'vendor/models/model.json'
            if (Test-Path -LiteralPath $repoModelJson -PathType Leaf) {
                $selectedModelJson = $repoModelJson
            } else {
                $selectedModelJson = ''
            }
        }

        $stagePairs = @()
        if ($selectedModelJson) {
            $mj = Get-Content -LiteralPath $selectedModelJson -Raw -Encoding UTF8 | ConvertFrom-Json
            $modelFile = [string]$mj.onnx_file
            if (-not $modelFile) { throw "Precise model.json is missing onnx_file: $selectedModelJson" }
            $onnxSource = Join-Path $modelSource $modelFile
            if (-not $env:DUPESIFT_MODEL_DIR -and -not (Test-Path -LiteralPath $onnxSource -PathType Leaf)) {
                $onnxSource = Join-Path $RepoRoot "vendor/models/files/$modelFile"
            }
            $stagePairs += ,@($selectedModelJson, 'model.json')
            $stagePairs += ,@($onnxSource, $modelFile)
            if ($mj.pca -and $mj.pca.file) {
                $pcaFile = [string]$mj.pca.file
                $pcaSource = Join-Path $modelSource $pcaFile
                if (-not (Test-Path -LiteralPath $pcaSource -PathType Leaf)) {
                    $pcaSource = Join-Path $RepoRoot "vendor/models/$pcaFile"
                }
                $stagePairs += ,@($pcaSource, $pcaFile)
            }
        } else {
            $modelManifest = Get-Content -Encoding UTF8 (Join-Path $RepoRoot 'vendor/models/MANIFEST.toml')
            $modelMatch = $modelManifest | Select-String '^\s*file\s*=\s*"([^"]+)"' | Select-Object -First 1
            $pcaMatch = $modelManifest | Select-String '^\s*pca_file\s*=\s*"([^"]+)"' | Select-Object -First 1
            if (-not $modelMatch -or -not $pcaMatch) { throw "Precise model manifest is missing file or pca_file: $RepoRoot" }
            $modelFile = $modelMatch.Matches[0].Groups[1].Value
            $pcaFile = $pcaMatch.Matches[0].Groups[1].Value
            $onnxSource = Join-Path $modelSource $modelFile
            if (-not $env:DUPESIFT_MODEL_DIR -and -not (Test-Path -LiteralPath $onnxSource -PathType Leaf)) {
                $onnxSource = Join-Path $RepoRoot "vendor/models/files/$modelFile"
            }
            $stagePairs += ,@($onnxSource, $modelFile)
            $stagePairs += ,@((Join-Path $RepoRoot "vendor/models/$pcaFile"), $pcaFile)
        }

        foreach ($pair in $stagePairs) {
            if (-not (Test-Path -LiteralPath $pair[0] -PathType Leaf)) {
                throw "Precise scan asset missing: $($pair[0]) (run scripts/fetch-precise-assets.ps1)"
            }
            $target = Join-Path $stagedModels $pair[1]
            try { New-Item -ItemType HardLink -Path $target -Target $pair[0] -ErrorAction Stop | Out-Null }
            catch { Copy-Item -LiteralPath $pair[0] -Destination $target }
        }
        $env:DUPESIFT_MODEL_DIR = $stagedModels
        if (-not $env:DUPESIFT_ONNXRUNTIME_DIR) {
            $env:DUPESIFT_ONNXRUNTIME_DIR = Join-Path $RepoRoot 'vendor/onnxruntime/windows-x86_64'
        }
        # A missing runtime leaves the precise worker pending forever without an error; fail fast.
        if (-not (Get-ChildItem -LiteralPath $env:DUPESIFT_ONNXRUNTIME_DIR -Filter '*onnxruntime*' -File -ErrorAction SilentlyContinue)) {
            throw "ONNX Runtime missing: $env:DUPESIFT_ONNXRUNTIME_DIR (run scripts/fetch-precise-assets.ps1 or set DUPESIFT_ONNXRUNTIME_DIR)"
        }
        $override = "backend=$PreciseBackend"
        if ($PreciseSessions -gt 0) { $override += ",sessions=$PreciseSessions" }
        foreach ($item in ($state.previous_eval -split ',')) {
            if ($item -cmatch '^\s*spin\s*=\s*([01])\s*$') { $override += ",spin=$($Matches[1])" }
            if ($item -cmatch '^\s*split_decode_threads\s*=\s*([1-8])\s*$') { $override += ",split_decode_threads=$($Matches[1])" }
        }
        $env:DUPESIFT_PRECISE_EVAL = $override
        return $state
    } catch {
        Exit-EvalPrecise $state
        throw
    }
}

function Exit-EvalPrecise($State) {
    if (-not $State) { return }
    if ($null -ne $State.previous_model_dir) { $env:DUPESIFT_MODEL_DIR = $State.previous_model_dir } else { Remove-Item Env:DUPESIFT_MODEL_DIR -ErrorAction SilentlyContinue }
    if ($null -ne $State.previous_onnxruntime_dir) { $env:DUPESIFT_ONNXRUNTIME_DIR = $State.previous_onnxruntime_dir } else { Remove-Item Env:DUPESIFT_ONNXRUNTIME_DIR -ErrorAction SilentlyContinue }
    if ($null -ne $State.previous_eval) { $env:DUPESIFT_PRECISE_EVAL = $State.previous_eval } else { Remove-Item Env:DUPESIFT_PRECISE_EVAL -ErrorAction SilentlyContinue }
}

function Get-EvalLearnedAnalysisEnabled($State) {
    return [bool]($State -and $State.enabled)
}

function Test-EvalPreciseIdleProgress($Progress, $State) {
    if (-not $State -or -not $State.enabled) { return $true }
    return $Progress.precise_pending -eq 0 -and
        $Progress.precise_phase -eq 'idle' -and
        $Progress.precise_done -gt 0 -and
        $Progress.precise_last_pass_finished_at -gt 0
}

function Get-EvalPreciseSummary($Progress, $State) {
    if (-not $State -or -not $State.enabled) { return $null }
    return [ordered]@{
        backend = $State.backend
        sessions = $State.sessions
        done = $Progress.precise_done
        failed = $Progress.precise_failed
        pending = $Progress.precise_pending
        phase = $Progress.precise_phase
        last_pass_finished_at = $Progress.precise_last_pass_finished_at
    }
}

function Assert-EvalPreciseComplete($Summary) {
    if (-not $Summary) { return }
    if (
        $Summary.last_pass_finished_at -le 0 -or
        $Summary.done -eq 0 -or
        $Summary.failed -gt 0 -or
        $Summary.pending -gt 0
    ) {
        throw "Precise scan incomplete: done $($Summary.done), failed $($Summary.failed), pending $($Summary.pending), phase $($Summary.phase), last pass $($Summary.last_pass_finished_at)"
    }
}

function Assert-EvalPreciseNoPcaFallback([Parameter(Mandatory = $true)][string]$RunDir) {
    $fallback = Get-ChildItem -LiteralPath $RunDir -Filter 'server.*.log' -ErrorAction SilentlyContinue |
        Select-String -Pattern 'PCA matrix (not found|rejected)' | Select-Object -First 1
    if ($fallback) {
        throw "Precise scan ran without the pinned PCA matrix: $($fallback.Line)"
    }
}

function Wait-EvalReady([string]$Base, [scriptblock]$CheckMemory = {}) {
    $deadline = (Get-Date).AddSeconds(60)
    $attempt = 0
    while ($true) {
        & $CheckMemory
        $attempt++
        try {
            if ((Invoke-WebRequest -UseBasicParsing "$Base/health/ready" -TimeoutSec 5).StatusCode -eq 200) {
                Write-Host "readiness attempt=$attempt status=200"
                return
            }
        } catch {
            $status = if ($_.Exception.Response) { [int]$_.Exception.Response.StatusCode } else { 'unavailable' }
            $phase = 'unknown'
            try { $phase = ($_.ErrorDetails.Message | ConvertFrom-Json).phase } catch {}
            Write-Host "readiness attempt=$attempt status=$status phase=$phase"
        }
        if ((Get-Date) -gt $deadline) { throw '엔진이 60초 안에 준비되지 않음 (server.err.log 확인)' }
        Start-Sleep -Milliseconds 500
    }
}

function Assert-EvalFinalMemory($State, [string]$RunDir) {
    if ($State.failure_reason) {
        [ordered]@{ status = 'failed'; failure_reason = $State.failure_reason; memory = $State } | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $RunDir 'result.json')
        throw $State.failure_reason
    }
}

function Start-EvalServer([string]$Server, [string]$RepoRoot, [string]$RunDir, [int]$Port, [int]$MemoryLimitMB, [int]$MemoryWarningPercent, [switch]$RecordSamples) {
    $limited = Start-LimitedProcess -File $Server -Cwd $RepoRoot -Log (Join-Path $RunDir 'server.out.log') -ErrorLog (Join-Path $RunDir 'server.err.log') -MemoryLimitMB $MemoryLimitMB
    [pscustomobject]@{
        Process = $limited.Process
        Job = $limited.Job
        Base = "http://127.0.0.1:$Port"
        RunDir = $RunDir
        MemoryLimitMB = $MemoryLimitMB
        MemoryWarningPercent = $MemoryWarningPercent
        MemoryFailure = ''
        MemoryPhase = 'startup'
        RecordSamples = $RecordSamples.IsPresent
        MemorySamples = New-Object System.Collections.Generic.List[object]
        RpcSamples = New-Object System.Collections.Generic.List[object]
    }
}

function Start-EvalIndexCommand($Session) {
    $deadline = (Get-Date).AddSeconds(60)
    while ($true) {
        try { Invoke-Rpc $Session 'run_command' @{ command = 'start' } | Out-Null; return }
        catch {
            if ($Session.MemoryFailure -or $Session.Process.HasExited -or (Get-Date) -gt $deadline) {
                throw "인덱싱을 시작하지 못함 ($(Join-Path $Session.RunDir 'server.err.log') 확인): $($_.Exception.Message)"
            }
        }
        Start-Sleep -Seconds 1
    }
}

function Stop-EvalServer($Session, [switch]$Force) {
    try {
        if ($Force) {
            [void][dupesiftEvalPriority]::TerminateJobObject($Session.Job, 0)
        } else {
            try { Invoke-RestMethod -Method Post -Uri "$($Session.Base)/api/rpc/shutdown_server" -ContentType 'application/json' -Body '{}' -TimeoutSec 5 | Out-Null } catch {}
        }
        if (-not $Session.Process.WaitForExit(30000)) { Stop-Process -Id $Session.Process.Id -Force }
    } finally {
        if ($Session.Job) { [dupesiftEvalPriority]::Close($Session.Job) }
        $Session.Process.Dispose()
    }
}

function Invoke-EvalIndexing {
    param(
        [string]$Server, [string]$RepoRoot, [string]$Folder, [string]$RunDir, [int]$Port,
        [int]$WorkerLimit, [string]$ThrottleMode, [int]$TimeoutMinutes,
        [int]$MemoryLimitMB, [int]$MemoryWarningPercent, [string]$ResolvedFfmpeg,
        [bool]$Precise, [string]$PreciseBackend, [int]$PreciseSessions,
        [switch]$GpuInference, [switch]$RequireComplete
    )
    $env:DUPESIFT_DATA_DIR = $RunDir
    $env:DUPESIFT_HOST = '127.0.0.1'
    $env:DUPESIFT_PORT = "$Port"
    $env:DUPESIFT_HEADLESS = '1'
    $previousFfmpegDir = $env:DUPESIFT_FFMPEG_DIR
    if ($resolvedFfmpeg) { $env:DUPESIFT_FFMPEG_DIR = $resolvedFfmpeg }
    elseif (-not $env:DUPESIFT_FFMPEG_DIR) { $env:DUPESIFT_FFMPEG_DIR = Join-Path $RepoRoot 'vendor/ffmpeg/windows-x86_64' }
    $preciseState = Enter-EvalPrecise -Precise:$Precise -PreciseBackend $PreciseBackend -PreciseSessions $PreciseSessions -RunDir $RunDir -RepoRoot $RepoRoot
    $observedPrivateBytes = 0L
    $indexStartedAt = $null
    $firstIdleAt = $null
    $preciseSummary = $null

    $session = Start-EvalServer $server $RepoRoot $RunDir $Port $MemoryLimitMB $MemoryWarningPercent -RecordSamples
    $proc = $session.Process
    $priorityJob = $session.Job
    try {
        Wait-EvalReady $session.Base { Test-EvalMemory $session }

        # set_settings takes only the changed fields (IPC v63). Folders are added/removed, not replaced.
        $target = (Resolve-Path $Folder).Path
        $current = Invoke-Rpc $session 'get_settings'
        $patch = @{
            add_folders = @($target)
            learned_analysis_enabled = [bool](Get-EvalLearnedAnalysisEnabled $preciseState)
            cpu_throttle = $ThrottleMode
        }
        $stale = @($current.scan_folders | Where-Object { $_ -ne $target })
        if ($stale.Count -gt 0) { $patch.remove_folders = $stale }
        if ($GpuInference) { $patch.gpu_inference = $true }
        if ($WorkerLimit -gt 0) { $patch.idle_worker_count = $WorkerLimit }
        Invoke-Rpc $session 'set_settings' @{ settings = $patch } | Out-Null

        Start-EvalIndexCommand $session
        $indexStartedAt = [DateTime]::UtcNow
        $session.MemoryPhase = 'indexing'

        # Idle must hold for $idleConfirmSeconds of 1 s polls before the run ends; the run's wall time is
        # the first idle poll of that streak (elapsed_to_idle_seconds), so the confirmation tail is
        # not measured. Before: 5 s polls x 3 stable checks, a 10-15 s tail folded into the wall time.
        $idleConfirmSeconds = 5
        $stable = 0
        $firstIdleAt = $null
        $deadline = (Get-Date).AddMinutes($TimeoutMinutes)
        while ($stable -lt $idleConfirmSeconds) {
            if ((Get-Date) -gt $deadline) { throw "Indexing timed out after $TimeoutMinutes minutes" }
            Start-Sleep -Seconds 1
            Test-EvalMemory $session
            $p = Invoke-Rpc $session 'daemon_progress'
            $e = Invoke-Rpc $session 'engine_status'
            $session.MemoryPhase = if ($e.matching) { 'matching' } elseif ($p.partial_running -gt 0) { 'partial-indexing' } else { 'indexing-or-idle' }
            Test-EvalMemory $session
            $proc.Refresh()
            if ($proc.PriorityClass -notin @([Diagnostics.ProcessPriorityClass]::BelowNormal, [Diagnostics.ProcessPriorityClass]::Idle)) {
                throw 'Server failed to maintain BelowNormal priority'
            }
            $observedPrivateBytes = [Math]::Max($observedPrivateBytes, $proc.PrivateMemorySize64)
            $queued = $p.pending + $p.running + $p.partial_pending + $p.partial_running
            if ($preciseState.enabled) { $queued += $p.precise_pending }
            $busy = $p.folder_scanning -or $queued -gt 0 -or $e.matching
            if ($preciseState.enabled) {
                $busy = $busy -or ($p.precise_phase -ne 'idle')
            }
            if ($p.done -gt 0 -and -not $busy -and (Test-EvalPreciseIdleProgress $p $preciseState)) {
                if ($stable -eq 0) { $firstIdleAt = [DateTime]::UtcNow }
                $stable++
            } else {
                $stable = 0
                $firstIdleAt = $null
            }
            if ($stable -gt 1) { continue }
            Write-Host ("Queued {0} Running {1} Done {2} Failed {3} Partial {4}/{5} Precise(pending/done/phase/time) {6}/{7}/{8}/{9} Matching {10}" -f `
                $p.pending, $p.running, $p.done, $p.failed, $p.partial_pending, $p.partial_running, $p.precise_pending, $p.precise_done, $p.precise_phase, $p.precise_last_pass_finished_at, $e.matching)
        }
        $preciseSummary = Get-EvalPreciseSummary $p $preciseState
        Assert-EvalPreciseComplete $preciseSummary
        if ($p.failed -gt 0) {
            if ($RequireComplete) { throw "Indexing failed for $($p.failed) file(s); run is incomplete" }
            Write-Warning "Indexing failed for $($p.failed) file(s); see the scoring report"
        }
    } catch {
        [ordered]@{ status = 'failed'; failure_reason = $_.Exception.Message; memory_failure = $session.MemoryFailure } | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $RunDir 'result.json')
        throw
    } finally {
        try {
            $state = Write-JobMemoryState -Job $priorityJob -Path (Join-Path $RunDir 'memory-state.json') -MemoryLimitMB $MemoryLimitMB -MemoryWarningPercent $MemoryWarningPercent -FailureReason $session.MemoryFailure
            $metrics = [ordered]@{
                memory = $state
                memory_samples = @($session.MemorySamples.ToArray())
                worker_limit = $WorkerLimit
                throttle_mode = $ThrottleMode
                priority_job_applied = [bool]$priorityJob
                job_peak_committed_bytes = $(if ($priorityJob) { [dupesiftEvalPriority]::PeakCommitted($priorityJob) } else { $null })
                job_io_counters = $(if ($priorityJob) { $io = [dupesiftEvalPriority]::JobIoCounters($priorityJob); [ordered]@{ read_ops = $io.Reads; write_ops = $io.Writes; other_ops = $io.Others; read_bytes = $io.ReadBytes; write_bytes = $io.WriteBytes; other_bytes = $io.OtherBytes } } else { $null })
                elapsed_to_observed_idle_seconds = $(if ($indexStartedAt) { ([DateTime]::UtcNow - $indexStartedAt).TotalSeconds } else { $null })
                elapsed_to_idle_seconds = $(if ($indexStartedAt -and $firstIdleAt) { ($firstIdleAt - $indexStartedAt).TotalSeconds } else { $null })
                server_observed_private_bytes = $observedPrivateBytes
                memory_sample_interval_seconds = 1
                rpc_samples = @($session.RpcSamples.ToArray())
                precise = $preciseSummary
            }
            $metrics | ConvertTo-Json -Depth 5 | Set-Content -Encoding UTF8 (Join-Path $RunDir 'metrics.json')
            Assert-EvalFinalMemory -State $state -RunDir $RunDir
        } finally {
            try {
                Stop-EvalServer $session
            } finally {
                'DUPESIFT_DATA_DIR', 'DUPESIFT_HOST', 'DUPESIFT_PORT', 'DUPESIFT_HEADLESS' |
                    ForEach-Object { Remove-Item "Env:$_" -ErrorAction SilentlyContinue }
                if ($previousFfmpegDir) { $env:DUPESIFT_FFMPEG_DIR = $previousFfmpegDir }
                else { Remove-Item Env:DUPESIFT_FFMPEG_DIR -ErrorAction SilentlyContinue }
                Exit-EvalPrecise $preciseState
            }
        }
    }

    if ($preciseState.enabled) {
        try { Assert-EvalPreciseNoPcaFallback $RunDir }
        catch {
            [ordered]@{ status = 'failed'; failure_reason = 'precise-pca-fallback'; message = $_.Exception.Message } | ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $RunDir 'result.json')
            throw
        }
    }
}

function Test-EvalMemory($Session) {
    if (-not $session.Job) { return }
    $state = Write-JobMemoryState -Job $session.Job -Path (Join-Path $session.RunDir 'memory-state.json') -MemoryLimitMB $session.MemoryLimitMB -MemoryWarningPercent $session.MemoryWarningPercent -FailureReason $session.MemoryFailure
    if ($session.RecordSamples) {
        $session.MemorySamples.Add([pscustomobject]@{ phase = $session.MemoryPhase; memory = $state })
    }
    if ($state.failure_reason) {
        $session.MemoryFailure = $state.failure_reason
        Write-Warning ("평가 중단: " + ($state | ConvertTo-Json -Compress))
        [void][dupesiftEvalPriority]::TerminateJobObject($session.Job, 1)
        throw $state.failure_reason
    }
    if ($session.Process.HasExited) { throw "평가 서버 종료 (exit $($session.Process.ExitCode))" }
}

# A whole-PC pause of about 60 s (FFmpeg spawn and every handler stalled together) failed a run at the
# old 5 s limit (border2-hard-001, 2026-11-05). Latency is recorded separately in rpcSamples.
function Invoke-Rpc($Session, [string]$cmd, $body = @{}, [int]$TimeoutSec = 90) {
    Test-EvalMemory $session
    $watch = [Diagnostics.Stopwatch]::StartNew()
    try {
        Invoke-RestMethod -Method Post -Uri "$($session.Base)/api/rpc/$cmd" -ContentType 'application/json' `
            -Body ($body | ConvertTo-Json -Depth 8) -TimeoutSec $TimeoutSec
    } finally {
        if ($session.RecordSamples -and $cmd -in @('daemon_progress', 'engine_status')) {
            $session.RpcSamples.Add([pscustomobject]@{ command = $cmd; elapsed_ms = $watch.Elapsed.TotalMilliseconds })
        }
    }
}
