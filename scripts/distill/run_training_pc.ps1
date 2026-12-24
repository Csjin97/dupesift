<#
.SYNOPSIS
  One entry point for the CUDA training PC: environment, data check, teacher cache,
  batch probe, Small 224 pilot, export and DISC21 evaluation.

.DESCRIPTION
  Every stage writes "STEP <name>" and finally "EXIT=<code>" to
  <DistillRoot>\runs\training-pc.log. Stages resume:
  - cache_teacher.py revalidates finished shards.
  - train.py resumes from checkpoint-latest.pt.
  The process runs BelowNormal and child processes inherit it. Venv, pip cache,
  temp files and outputs all stay under D:.

  Run it from the repo root, for example:
    .\scripts\distill\run_training_pc.ps1 -Stage all
#>
[CmdletBinding()]
param(
    [ValidateSet('setup', 'data', 'check', 'cache', 'probe', 'pilot', 'all')]
    [string]$Stage = 'all',
    [string]$DistillRoot = 'D:\dupesift-distill',
    [string]$Venv = 'D:\dupesift-distill-cuda',
    [string]$Backbone = 'small',
    [int]$InputSize = 224,
    # 'full' is the plan's main run: 125000 images, 30 epochs (plan.md item 3).
    [ValidateSet('pilot', 'full')]
    [string]$Preset = 'pilot',
    [int]$Epochs = 0,
    [int]$MaxImages = 0,
    [int]$NumWorkers = 6
)
if ($Epochs -le 0) { $Epochs = if ($Preset -eq 'full') { 30 } else { 5 } }
if ($MaxImages -le 0) { $MaxImages = if ($Preset -eq 'full') { 125000 } else { 50000 } }

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$kit = Join-Path $repo 'scripts\distill'
$teacher = Join-Path $repo 'vendor\models\files\sscd_disc_mixup.onnx'
$teacherTorchscript = Join-Path $repo 'data\eval\models\sscd_disc_mixup.torchscript.pt'
$teacherUrl = 'https://dl.fbaipublicfiles.com/sscd-copy-detection/sscd_disc_mixup.torchscript.pt'
$teacherTorchscriptSha = '9F26BD4C848CC19B73D2AE92EEA6E04886F61A7B764CEB7A13AEEE62E6A6DB56'
$data = Join-Path $DistillRoot 'data'
$trainManifest = Join-Path $data 'pilot-training.jsonl'
$validManifest = Join-Path $data 'pilot-validation-disc21.jsonl'
$trainCache = Join-Path $DistillRoot 'cache\sscd-disc-mixup'
$validCache = Join-Path $DistillRoot 'cache\sscd-disc21-validation'
$runName = "$Preset-$Backbone-$InputSize"
$runDir = Join-Path $DistillRoot "runs\$runName"
$probeDir = Join-Path $DistillRoot "runs\batch-probe-$Backbone-$InputSize"
$log = Join-Path $DistillRoot 'runs\training-pc.log'
$python = Join-Path $Venv 'Scripts\python.exe'

New-Item -ItemType Directory -Force (Join-Path $DistillRoot 'runs'), (Join-Path $DistillRoot 'tmp') | Out-Null
$env:TEMP = $env:TMP = Join-Path $DistillRoot 'tmp'
$env:PIP_CACHE_DIR = Join-Path $DistillRoot 'pip-cache'
$env:HF_HOME = Join-Path $DistillRoot 'hf'
$env:PYTHONUNBUFFERED = '1'
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'

function Write-Log([string]$line) {
    $stamped = "$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') $line"
    Write-Host $stamped
    Add-Content -Path $log -Value $stamped -Encoding UTF8
}

function Invoke-Logged([string]$exe, [string[]]$arguments) {
    Write-Log "RUN $exe $($arguments -join ' ')"
    # Python warnings go to stderr. With 'Stop', PowerShell turns each such line into a terminating
    # error (the 2026-12-25 run stopped on a torch FutureWarning and an HF Hub notice); only the
    # exit code decides failure here.
    $ErrorActionPreference = 'Continue'
    & $exe @arguments 2>&1 | ForEach-Object {
        $text = "$_"
        Write-Host $text
        Add-Content -Path $log -Value $text -Encoding UTF8
    }
    if ($LASTEXITCODE -ne 0) { throw "$exe exited with $LASTEXITCODE" }
}

function Invoke-Setup {
    Write-Log 'STEP setup'
    if (-not (Test-Path $python)) { Invoke-Logged 'py' @('-3.12', '-m', 'venv', $Venv) }
    Invoke-Logged $python @('-m', 'pip', 'install', '--upgrade', 'pip')
    # The PyPI torch wheel for Windows is CPU-only, so take it from the PyTorch CUDA index.
    # An RTX 50 series card (sm_120) needs CUDA 12.8 or newer.
    $installed = $false
    foreach ($cuda in 'cu130', 'cu129', 'cu128') {
        try {
            Invoke-Logged $python @('-m', 'pip', 'install', 'torch==2.15.0', 'torchvision==0.29.2',
                '--index-url', "https://download.pytorch.org/whl/$cuda")
            $installed = $true
            break
        } catch { Write-Log "torch $cuda wheel unavailable: $_" }
    }
    if (-not $installed) { throw 'no CUDA torch 2.15.0 wheel found (cu130/cu129/cu128)' }
    Invoke-Logged $python @('-m', 'pip', 'install', '-r', (Join-Path $kit 'requirements-common.txt'), 'onnxruntime-gpu==1.32.0')
    Invoke-Logged $python @('-c', @'
import torch
assert torch.cuda.is_available(), "torch CUDA unavailable"
name = torch.cuda.get_device_name(0)
cap = torch.cuda.get_device_capability(0)
arch = torch.cuda.get_arch_list()
print("torch", torch.__version__, "cuda", torch.version.cuda, name, cap, arch)
assert f"sm_{cap[0]}{cap[1]}" in arch, f"wheel has no kernels for sm_{cap[0]}{cap[1]}"
x = torch.randn(1024, 1024, device="cuda"); print("matmul ok", float((x @ x).sum()) == float((x @ x).sum()))
'@)
    if (-not (Test-Path $teacher)) {
        # Upstream ships TorchScript only. Export once on this PC; the teacher cache is built
        # here too, so it keys on this PC's export.
        if (-not (Test-Path $teacherTorchscript)) {
            New-Item -ItemType Directory -Force (Split-Path $teacherTorchscript) | Out-Null
            Write-Log "download $teacherUrl"
            Invoke-WebRequest -Uri $teacherUrl -OutFile "$teacherTorchscript.part"
            Move-Item "$teacherTorchscript.part" $teacherTorchscript -Force
        }
        $sha = (Get-FileHash $teacherTorchscript -Algorithm SHA256).Hash
        if ($sha -ne $teacherTorchscriptSha) { throw "teacher TorchScript SHA-256 $sha differs from $teacherTorchscriptSha" }
        Push-Location $kit
        try { Invoke-Logged $python @('export_teacher.py') } finally { Pop-Location }
    }
}

function Invoke-Data {
    Write-Log 'STEP data'
    if (-not (Test-Path $trainManifest) -and -not (Test-Path ($trainManifest -replace '\.jsonl$', '.orig.jsonl'))) {
        # The pilot manifests ship with the repo (9 MB xz); the data itself is downloaded below.
        New-Item -ItemType Directory -Force $data | Out-Null
        Invoke-Logged 'tar' @('-xf', (Join-Path $kit 'manifests\pilot-manifests-20261224.tar.xz'), '-C', $data)
    }
    foreach ($name in 'pilot-training.jsonl', 'pilot-validation-disc21.jsonl', 'video-candidates.jsonl', 'pilot-download-report.json') {
        if (-not (Test-Path (Join-Path $data $name)) -and -not (Test-Path (Join-Path $data ($name -replace '\.jsonl$', '.orig.jsonl')))) {
            throw "missing $data\$name; extract distill-manifests.tar.xz into $data first"
        }
    }
    # Rebuild the data tree from the manifests' original sources (Open Images, DISC21, Commons).
    # Needs about 48 GB of downloads; finished files are skipped on rerun.
    if (-not (Test-Path (Join-Path $repo 'vendor\ffmpeg\windows-x86_64\ffmpeg.exe'))) {
        Invoke-Logged 'pwsh' @('-NoProfile', '-File', (Join-Path $repo 'scripts\fetch-ffmpeg.ps1'))
    }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Logged $python @((Join-Path $kit 'fetch_manifest_data.py'), '--data-root', $data,
        '--download-root', (Join-Path $DistillRoot 'download\refetch'), '--only', 'all')
    Write-Log ('data {0:N0} s' -f $sw.Elapsed.TotalSeconds)
}

function Invoke-Check {
    Write-Log 'STEP check'
    $rows = (Get-Content $trainManifest | Measure-Object -Line).Lines
    $valid = (Get-Content $validManifest | Measure-Object -Line).Lines
    Write-Log "train rows $rows, DISC21 validation rows $valid"
    # A refetch drops rows whose source is gone; more than 5% missing means a broken download.
    if ($rows -lt 118750 -or $valid -lt 4750) { throw 'more than 5% of the 125000/5000 rows are missing' }
    $report = Get-Content (Join-Path $data 'pilot-download-report.json') -Raw | ConvertFrom-Json
    if ($report.disc21_training_inclusion -ne $false) { throw 'DISC21 must not be in the training set' }
    Write-Log "teacher sha256 $((Get-FileHash $teacher -Algorithm SHA256).Hash)"
    Push-Location $kit
    try {
        Invoke-Logged $python @('-c', "from common import OnnxRunner; r = OnnxRunner(r'$teacher', 'cuda'); print('ORT providers', r.session.get_providers())")
    } finally { Pop-Location }
    $free = (Get-PSDrive ($DistillRoot.Substring(0, 1))).Free / 1GB
    Write-Log ('free space {0:N1} GiB' -f $free)
    if ($free -lt 30) { throw 'need at least 30 GiB free for caches and checkpoints' }
}

function Invoke-Cache {
    Write-Log 'STEP cache'
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Logged $python @((Join-Path $kit 'cache_teacher.py'), '--manifest', $trainManifest,
        '--cache-dir', $trainCache, '--teacher-model', $teacher, '--device', 'cuda',
        '--batch-size', '64', '--shard-size', '4096')
    Write-Log ('train cache {0:N0} s' -f $sw.Elapsed.TotalSeconds)
    $sw.Restart()
    Invoke-Logged $python @((Join-Path $kit 'cache_teacher.py'), '--manifest', $validManifest,
        '--cache-dir', $validCache, '--teacher-model', $teacher, '--device', 'cuda',
        '--batch-size', '64', '--shard-size', '4096')
    Write-Log ('validation cache {0:N0} s' -f $sw.Elapsed.TotalSeconds)
}

function Invoke-Probe {
    Write-Log 'STEP probe'
    Invoke-Logged $python @((Join-Path $kit 'train.py'), '--manifest', $trainManifest,
        '--cache-dir', $trainCache, '--output-dir', $probeDir, '--preset', 'pilot',
        '--backbone', $Backbone, '--input-size', "$InputSize", '--device', 'cuda',
        '--memory-bank-size', '8192', '--probe-batch', '--probe-max-batch', '256',
        '--probe-steps', '3', '--num-workers', '0')
}

function Get-PilotBatch {
    $report = Get-Content (Join-Path $probeDir 'batch-probe.json') -Raw | ConvertFrom-Json
    $largest = [int]$report.largest.batch_size
    if ($largest -lt 8) { throw "batch probe fit only $largest" }
    # One power-of-two step below the largest fit, for headroom (README "batch probe").
    [int]([Math]::Min(64, $largest / 2))
}

function Invoke-Pilot {
    Write-Log 'STEP pilot'
    $batch = Get-PilotBatch
    Write-Log "pilot batch $batch"
    $trainArgs = @((Join-Path $kit 'train.py'), '--manifest', $trainManifest, '--cache-dir', $trainCache,
        '--output-dir', $runDir, '--preset', $Preset, '--max-images', "$MaxImages",
        '--backbone', $Backbone, '--input-size', "$InputSize", '--device', 'cuda',
        '--batch-size', "$batch", '--num-workers', "$NumWorkers", '--epochs', "$Epochs",
        '--seed', '20261124', '--memory-bank-size', '8192')
    $latest = Join-Path $runDir 'checkpoint-latest.pt'
    if (Test-Path $latest) { $trainArgs += @('--resume', $latest) }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Logged $python $trainArgs
    Write-Log ('train {0:N0} s' -f $sw.Elapsed.TotalSeconds)

    $onnx = Join-Path $runDir "$runName.onnx"
    Invoke-Logged $python @((Join-Path $kit 'export.py'), '--checkpoint', $latest, '--output', $onnx,
        '--input-size', "$InputSize")
    Invoke-Logged $python @((Join-Path $kit 'evaluate.py'), '--manifest', $validManifest,
        '--teacher-cache', $validCache, '--student-model', $onnx, '--device', 'cuda',
        '--output', (Join-Path $runDir 'eval-disc21.json'), '--repo-root', $repo)

    # Bundle what the measuring PC needs: the ONNX model, reports and the log, without checkpoints.
    $bundle = Join-Path $DistillRoot "return\$runName"
    New-Item -ItemType Directory -Force $bundle | Out-Null
    Copy-Item $onnx, (Join-Path $runDir '*.json'), (Join-Path $probeDir 'batch-probe.json'), $log -Destination $bundle -Force
    $zip = "$bundle.zip"
    Compress-Archive -Path (Join-Path $bundle '*') -DestinationPath $zip -Force
    Write-Log "RESULT $zip"
}

try {
    Write-Log "START stage=$Stage repo=$repo commit=$(git -C $repo rev-parse --short HEAD)"
    switch ($Stage) {
        'setup' { Invoke-Setup }
        'data' { Invoke-Data }
        'check' { Invoke-Check }
        'cache' { Invoke-Cache }
        'probe' { Invoke-Probe }
        'pilot' { Invoke-Pilot }
        'all' { Invoke-Setup; Invoke-Data; Invoke-Check;Invoke-Cache; Invoke-Probe; Invoke-Pilot }
    }
    Write-Log 'EXIT=0'
} catch {
    Write-Log "ERROR $_"
    Write-Log 'EXIT=1'
    exit 1
}
