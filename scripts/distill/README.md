# SSCD descriptor distillation kit

This kit trains `mobilenetv4_conv_small` or `mobilenetv4_conv_medium` to emit
the same descriptor interface as `sscd_disc_mixup`: float32 NCHW input named
`input`, output named `output`, 512 dimensions, and L2-normalized vectors. The
student head projects directly to 512 dimensions; it does not project to the
product's PCA-128 window space. `sscd_pca128_v2` and all current grading
thresholds therefore remain downstream of the model.

The current product is pinned to 320 square pixels and verifies the SSCD SHA-256.
Candidates default to 224 pixels, matching the 2026-11-23 CPU measurements for
Conv-Small and Conv-Medium; 256, 288, and 320 remain selectable. A later model
swap branch must change the Rust input size/model pin together. This repository
task intentionally makes no product-code change.

## Environment

Use Python 3.11 or 3.12. Keep venvs, Hugging Face weights, teacher caches, and
runs on `D:`. DirectML has its own environment because `torch-directml` pins
PyTorch 2.4.1; do not install it over the CUDA/CPU environment.

CPU (smoke test and this PC):

```powershell
py -3.12 -m venv D:\dupesift-distill-cpu
D:\dupesift-distill-cpu\Scripts\Activate.ps1
python -m pip install -r scripts\distill\requirements.txt
```

CUDA/cloud:

```powershell
python -m venv D:\dupesift-distill-cuda
D:\dupesift-distill-cuda\Scripts\Activate.ps1
python -m pip install -r scripts\distill\requirements-cuda.txt
python -c "import torch; assert torch.cuda.is_available()"
```

If the cloud host requires a vendor-specific CUDA wheel, install the same pinned
`torch==2.15.0` and `torchvision==0.29.2` pair from the matching official PyTorch
wheel index, then install the remainder of `requirements-cuda.txt`.

DirectML (Ryzen AI / Radeon 780M iGPU):

```powershell
py -3.11 -m venv D:\dupesift-distill-dml
D:\dupesift-distill-dml\Scripts\Activate.ps1
python -m pip install -r scripts\distill\requirements-directml.txt
python -c "import torch_directml as dml; print(dml.device())"
```

The same scripts use `--device cpu`, `--device cuda`, or
`--device directml`; no code changes are needed. `--device auto` prefers CUDA,
then DirectML, then CPU. DirectML is a public-preview PyTorch backend and may
have unsupported operators on a newer architecture; an explicit device failure
is never silently retried as CPU.

## Data manifest and held-out boundary

The supplied `prepare_data.py` emits this manifest shape:

```json
{"id":"openimages-0123456789abcdef","path":"openimages-v7/0123456789abcdef.jpg","source":"openimages-v7","license":"CC-BY-2.0","license_url":"https://creativecommons.org/licenses/by/2.0/","commercial_use_allowed":true,"training_inclusion":true,"release_eligible":true,"author":"Creator","attribution_url":"https://www.flickr.com/photos/creator/123"}
```

Relative paths are relative to the manifest and IDs are unique. Every
Open Images row records creator, attribution/landing URL, source URL, license
URL, and the base64 source MD5. `shot`/`time_sec` enable 1-5 second same-shot
positives; still images without a temporal partner still use the
point/relational losses and a false temporal mask.

`prepare_data.py` accepts only Open Images rows licensed CC BY 2.0/3.0/4.0,
CC0, or Public Domain Mark. It rejects CC BY-NC, CC BY-SA, CC BY-ND, and
unknown terms. CC BY permits commercial use, adaptation, and sharing with
attribution; CC0/public-domain permits commercial use without a
copyright-license attribution obligation. The license grant permits commercial
adaptation and sharing, and weights do not redistribute source pixels, which
is the intended commercial-training basis; trained-weight status can be
jurisdiction-specific, so retain the attribution manifest and obtain release
counsel review. Open Images asks users to verify listed image status, while
privacy, publicity, trademark, portrait, and local-law rights remain separate.

The pipeline applies random crop/resize, color, blur, horizontal flip, overlay
text, picture-in-picture, and border attacks. It now also applies:

- a low-quality JPEG proxy for H.264/HEVC re-encode artifacts, with quality
  12/18/25/35/48/65 and 4:4:4 or chroma-subsampled output;
- a block resize/nearest-neighbor blend proxy for frames decoded without
  deblocking/loop filtering;
- temporal noref jitter in the measured `-0.7 .. +0.4 s` range. The data loader
  first selects a 1-5 s same-shot temporal positive, jitters that frame time,
  and selects the nearest same-shot sample. The clean teacher target remains
  the clean manifest frame selected by that (possibly jittered) sample index.

JPEG/blocking are fast deterministic-function shapes suitable for CPU data
loading. They are deliberately not a per-sample FFmpeg subprocess: the
distillation corpus is large, and these image proxies can cover the artifact
class without making every worker contend for an encoder. A future encoder
ablation can add low-rate H.264/HEVC crop re-encodes behind a separately
measured option; do not silently enable it for every training sample.

Teacher targets are computed from the clean 320 square frame only; repeated
training augmentations then reuse that cache.

Do not include VCSL, FIVR, VCDB, or synthetic-v2 evaluation items, including
nearby frames or duplicate copies of their sources. Preparation rejects
path/URL/title/source values containing `vcsl`, `fivr`, `vcdb`,
`synthetic_v2`, `synthetic-v2`, or `corpus_v2`; training rejects those source
names again.

### Pilot data preparation

The default 15GiB-bounded run downloads 50,000 Open Images thumbnails plus the
official 50k DISC21 development-query archive, then retains only 5,000 images.
The script sets its Windows priority to BelowNormal, resumes interrupted files, and stops
before download if its size plan does not fit:

```powershell
python scripts\distill\prepare_data.py `
  --data-root D:\dupesift-distill\data `
  --openimages-count 50000 --disc21-count 5000 `
  --download-workers 8 --max-total-gib 15
```

It produces `pilot.jsonl` (55,000 rows), `pilot-training.jsonl` (50,000
Open Images rows), `pilot-validation-disc21.jsonl` (5,000 DISC21 rows), and
JSON plan/report files. Every DISC21 row is tagged `source=disc21` with
`commercial_use_allowed=false`, `release_eligible=false`, and
`training_inclusion=false`. The DISC21 flag **must remain off for any released
model**. Training ignores these rows by default and rejects an enabled
commercial-ineligible row unless the explicit
`--allow-noncommercial-training-data` research override is used. Never use
that override for a shipping model.

For a later 500k-1M Open Images run, raise only `--openimages-count` after
obtaining storage/transfer approval and generating a new plan. Keep
`--disc21-count 5000` at most.

### Licensed-video preparation design (not downloaded)

Commercial release work must ingest videos through a reviewed provenance
manifest, not from a raw search result. `prepare_video_data.py` accepts
only the reviewed Commons/Internet Archive plan in
`docs/research/precise-distill-licensing-2026-11-24.md`, verify that every row
has `training_inclusion=true`, a commercial-eligible license
(CC0/Public Domain or CC BY), creator/attribution fields, source and landing
URLs, checksums, and a prior download-size plan, then decode locally. Do not
add or run a downloader until storage/transfer approval is given.

The decode topology must reproduce the planned split-noref product branch:

```powershell
ffmpeg -v error -hide_banner -nostdin `
  -skip_frame noref -skip_loop_filter all -threads:v 2 `
  -i <licensed-source-video> `
  -map 0:v:0 -an -sn -dn `
  -vf "fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=320:320" `
  -fps_mode passthrough -start_number 0 `
  D:\dupesift-distill\video-frames\<source-id>\frame-%09d.png
```

Emit one manifest row per PNG with `source`, `source_id`, `shot`, `time_sec`,
`license`, `license_url`, `commercial_use_allowed`, `training_inclusion`,
`release_eligible`, `author`, `attribution_url`, `original_url`, `phash_hex`,
and `sha256`.
Use the original source checksum for deduplication/audit and frame checksums
for cache integrity. `shot` is the source item; `time_sec` is the 1 fps sample
index before any later attack.

Preparation must run a two-stage leak filter before training:

1. reject metadata names/URLs/paths containing `vcsl`, `fivr`, `vcdb`,
   `synthetic_v2`, `synthetic-v2`, or `corpus_v2`;
2. reject candidates whose sampled noref frames match the stored VCSL/FIVR/
   VCDB/synthetic-v2 content fingerprints or teacher descriptors at the
   exact-duplicate threshold. This is required because stock/public archives
   can contain mirrors of evaluation clips even when metadata does not name
   those sets.

Blender open movies need an additional denylist because synthetic v2 already
uses Big Buck Bunny, Caminandes, Elephant's Dream / ED 1024, and Tears of
Steel. Exclude all copies, re-encodes, clips, and scene extracts of those
films, not only the canonical download names. All download, video, derived
PNG, cache, and run paths remain on `D:`.

The approved pilot command is:

```powershell
scripts\run-notify.ps1 -Run <run-id> `
  -Label "licensed video prepare" `
  -Script scripts\distill\prepare_video.ps1 `
  --data-root D:\dupesift-distill\data `
  --download-root D:\dupesift-distill\download\licensed-video `
  --target-frames 75000 --minimum-frames 50000 `
  --max-total-gib 40 --download-mib-s 6
```

The command discovers Commons first, falls back to Internet Archive only if the
approved source plan is short, writes/resumes `.part` downloads, limits the
transfer to 6 MiB/s, and preserves a source/plan/report JSONL trail. It stops
after 50,000-100,000 useful frames and removes no-pHash/black/static/eval-like
frames from the training set. `--plan-only` performs discovery and writes the
bounded byte/second plan without downloading.

The finished `pilot-training.jsonl` is Open Images plus `video-training.jsonl`;
DISC21 remains only in `pilot-validation-disc21.jsonl`. To combine an existing
audited video manifest while reproducing the Open Images preparation step, pass
`--video-manifest D:\dupesift-distill\data\video-training.jsonl` to
`prepare_data.py`.

## CUDA training PC (one script)

`scripts\distill\run_training_pc.ps1 -Stage all` runs, in order:
1. venv setup with the CUDA torch wheel (cu130/cu129/cu128 index, sm_120 check) and `onnxruntime-gpu`; if the teacher ONNX is missing, it downloads the TorchScript teacher (SHA-checked) and runs `export_teacher.py`
2. data: `fetch_manifest_data.py` rebuilds `D:\dupesift-distill\data` from the manifests' original sources. If the folder has no manifests, the stage extracts them from `scripts/distill/manifests/pilot-manifests-20261224.tar.xz`, which holds the original PC's manifests.
   - Downloads come to about 48 GB: Open Images 4 GB, the DISC21 archive 7.3 GB, Commons videos 36 GB at 6 MiB/s.
   - Each video is deleted after decoding.
   - Rows whose source is gone are dropped from the manifest, which is kept as `*.orig.jsonl`.
   - On the original PC, refetched files were pixel-identical to the originals.
3. manifest row check (at most 5% missing)
4. both teacher caches
5. batch probe
6. the Small 224 pilot, then export and the DISC21 evaluation

Each stage can rerun alone with `-Stage setup|data|check|cache|probe|pilot` and resumes where it stopped. The log goes to `D:\dupesift-distill\runs\training-pc.log`, which ends with an `EXIT=` line. The result is collected in `D:\dupesift-distill\return\<preset>-<backbone>-<size>.zip`: the ONNX model, the reports and the log, without checkpoints.

After the pilot, run the main runs with the cache already in place:
- `-Stage pilot -Preset full` (125,000 images, 30 epochs)
- the Medium 256 control: add `-Backbone medium -InputSize 256`. It needs its own probe (`-Stage probe` with the same options) and a teacher cache, which is keyed on the teacher, not on the student size.

Pilot on the RTX 5070 Ti (2026-12-25, Small 224, 50,000 images, 5 epochs, batch 64):
- data refetch about 2 h 11 min
- teacher cache 1,140 s (125,000 rows) plus 48 s (DISC21)
- training 636 s
- the probe fit batch 256 at 146 ms/step
- DISC21 teacher-student cosine mean 0.460 (median 0.469, p5 0.332), against 0.613 for the shipped Medium 256 from 30 epochs

The full Small 224 run is estimated at 636 s × 2.5 × 6, about 2.7 h.

## 0. Teacher ONNX

Upstream publishes TorchScript only, and the old pinned ONNX mirror is gone. `python scripts\distill\export_teacher.py` re-exports `data/eval/models/sscd_disc_mixup.torchscript.pt` (from `scripts/fetch-eval-sources.ps1`) to `vendor/models/files/sscd_disc_mixup.onnx`. It checks the export against TorchScript (cosine 1.0000000). The re-export's SHA-256 is `E3E3825E…`, not the old `6CF786F4…`. The teacher cache keys on these bytes, so build a cache with the same export that will read it. Caches do not move between PCs, so each PC exports its own.

## 1. Teacher cache

```powershell
$env:HF_HOME="D:\dupesift-distill\hf"
python scripts\distill\cache_teacher.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc-mixup `
  --teacher-model vendor\models\files\sscd_disc_mixup.onnx `
  --device directml --batch-size 8 --shard-size 4096
```

The cache is a sequence of float32 `[rows, 512]` NumPy shards plus
`metadata.json`. Re-running the same command validates completed shards and
recomputes only incomplete ones. Changing the manifest, teacher SHA-256,
preprocessing version, shard size, or row count fails instead of mixing
semantically different caches.

At the measured 75 ms/frame CPU teacher cost, 100,000 frames take about
`100,000 * 0.075 / 3600 = 2.08 h` of uninterrupted serial inference. Batch
efficiency can reduce elapsed wall time, but the estimate is the conservative
budget to plan with. Run this cache step on the training GPU/DirectML machine
when available. The 50,000-row release-training cache therefore budgets about
1.04 h on serial CPU; measure DirectML/GPU wall time rather than assuming a
speedup. Cache DISC21 separately for validation; never point training at it:

```powershell
python scripts\distill\cache_teacher.py `
  --manifest D:\dupesift-distill\data\pilot-validation-disc21.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc21-validation `
  --teacher-model vendor\models\files\sscd_disc_mixup.onnx `
  --device directml --batch-size 4 --shard-size 4096
```

## 2. Pilot on the H 255 / Radeon 780M PC

Generate or receive the 50,000-row release-training manifest and cache first,
then use this exact low-memory pilot command:

```powershell
python scripts\distill\train.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc-mixup `
  --output-dir D:\dupesift-distill\runs\pilot-small-224 `
  --preset pilot --max-images 50000 --backbone small --input-size 224 `
  --device directml --batch-size 4 --num-workers 2 `
  --epochs 5 --seed 20261124 --memory-bank-size 8192
```

Repeat with `--backbone medium` and optionally `--input-size 256` after the
Conv-Small run. Do not run two training jobs at once. For a long run use the
repository's `scripts\run-notify.ps1`; all scripts also accept explicit `D:`
cache/output paths, and Windows child processes inherit BelowNormal when the
wrapper is started BelowNormal.

The H 255 command uses `pilot-training.jsonl` so DISC21 bytes never enter the
release-training cache. The combined `pilot.jsonl` remains an audit/provenance
manifest; if it is used, `train.py` additionally consumes only rows whose
`training_inclusion` flag is true. Check `pilot-download-report.json` for
`disc21_training_inclusion: false` before every release-candidate run.

The objective is weighted point cosine plus point MSE, plus MSE on the full
batch teacher/student similarity matrices. By default a 8,192-entry FIFO
memory bank adds cross-similarities against recent teacher/student descriptors,
so batch 4-64 still compares each student view with thousands of samples.
The teacher and student bank storage is about 32 MiB at 8,192 x 512;
`--memory-bank-size 4096` uses about 16 MiB and `16384` about 64 MiB.
The queue state is saved with checkpoints. `--no-memory-bank` or
`--memory-bank-size 0` keeps the original in-batch-only relational path.
A masked 1-5 s same-shot term pulls temporal-positive student vectors together.
Defaults are 1.0 cosine, 0.1 MSE, 0.5 relational, and 0.25 temporal.

### H 255 memory and batch probe

Because Radeon 780M uses system memory, reserve more UMA framebuffer in BIOS
before testing. The exact menu differs by vendor: look under Advanced/AMD CBS
or chipset configuration for **UMA Frame Buffer Size** / integrated graphics
memory. On a 32 GB-or-larger machine start in the 4-8 GB range, leave enough
ordinary RAM for Windows and the data loader, save/reboot, and confirm the new
shared-GPU memory in Windows Task Manager. On 16 GB, start at 2-4 GB. Do not
lower OS headroom merely to force a larger ML batch.

With the cache ready, probe actual forward/backward/AdamW memory and timing;
the probe fills the same 8,192-entry bank and exits without training:

```powershell
python scripts\distill\train.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc-mixup `
  --output-dir D:\dupesift-distill\runs\batch-probe-small-224 `
  --preset pilot --backbone small --input-size 224 --device directml `
  --memory-bank-size 8192 --probe-batch --probe-max-batch 64 `
  --probe-steps 3 --num-workers 0
```

The command prints every tested size and the largest one that completed,
including mean/min/max milliseconds per optimizer step, and writes
`batch-probe.json`. Pick the largest fit with one lower batch step as safety
margin (the next smaller tested power of two); keep the 8,192 bank at first. If
the probe cannot fit batch 4, lower
the bank to 4,096 only after retesting, or increase UMA framebuffer and rerun.
For repeatable smoke tests use the same probe against `--device cpu` with a
small `--probe-max-batch`.

Training is deterministic at the data-seed/operation level. It stores model,
optimizer, epoch, next batch, global step, config, and RNG state in each
checkpoint. Resume from the most recent checkpoint:

```powershell
python scripts\distill\train.py ... --resume D:\dupesift-distill\runs\pilot-small-224\checkpoint-latest.pt
```

Do not claim bit-identical DirectML/CUDA/CPU training: vendor kernels may have
rounding differences. The seed, resume position, losses, and data order are
controlled identically.

### Copy `D:\dupesift-distill` to the H 255 PC

After preparation completes, copy the data folder using restartable `robocopy`.
On the source PC, first copy it to a mounted destination:

```powershell
Get-FileHash D:\dupesift-distill\data\pilot*.jsonl
robocopy D:\dupesift-distill Z:\dupesift-distill /E /DCOPY:T /COPY:DAT /Z /J /R:2 /W:2
```

Replace `Z:` with the network/external drive connected to the H 255 PC. On
that PC, if the mounted copy is still needed, make the requested local path:

```powershell
robocopy Z:\dupesift-distill D:\dupesift-distill /E /DCOPY:T /COPY:DAT /Z /J /R:2 /W:2
```

Copy the git checkout separately so `scripts\distill` and
`vendor\models\files\sscd_disc_mixup.onnx` are present. Then run:

The approved transfer archive contains the untarred-equivalent
`dupesift-distill/data` tree with `openimages-v7`, `video-frames`,
`disc21-validation`, all pilot/validation/license/report manifests, and
`README-transfer.txt`. Extract it with:

```powershell
New-Item -ItemType Directory -Force D:\dupesift-distill | Out-Null
tar -xf D:\dupesift-distill-data-YYYYMMDD.tar -C D:\
```

After extraction, verify:

```powershell
(Get-Content D:\dupesift-distill\data\pilot-training.jsonl | Measure-Object -Line).Lines
(Get-Content D:\dupesift-distill\data\pilot-validation-disc21.jsonl | Measure-Object -Line).Lines
```

The approved pilot uses 125,000 training rows and 5,000 separate DISC21
validation rows. Do not copy `download/licensed-video`, `video-scratch`, or
task temp logs to the H 255 PC; only decoded frames and provenance manifests are
required.

Create or refresh that transfer archive with:

```powershell
scripts\run-notify.ps1 -Run <run-id> `
  -Label "package distill transfer data" `
  -Script scripts\distill\package_data.ps1 `
  --distill-root D:\dupesift-distill `
  --output D:\dupesift-distill\transfer\dupesift-distill-data-YYYYMMDD.tar
```

Packaging verifies member names, file count, source payload bytes, and writes
the tar SHA-256 beside the JSON report. Raw videos, `.part` files, decode
scratch, and task logs are intentionally outside the archive.

```powershell
Set-Location D:\src\dupesift
py -3.11 -m venv D:\dupesift-distill-dml
D:\dupesift-distill-dml\Scripts\Activate.ps1
python -m pip install -r scripts\distill\requirements-directml.txt
python -c "import torch_directml as dml; print(dml.device())"
python scripts\distill\cache_teacher.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc-mixup `
  --teacher-model vendor\models\files\sscd_disc_mixup.onnx `
  --device directml --batch-size 4 --shard-size 4096
python scripts\distill\train.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc-mixup `
  --output-dir D:\dupesift-distill\runs\pilot-small-224 `
  --preset pilot --max-images 50000 --backbone small --input-size 224 `
  --device directml --batch-size 4 --num-workers 2 --epochs 5 `
  --seed 20261124 --memory-bank-size 8192
```

## 3. Full run

Use the `full` preset with a held-out-disjoint manifest of up to one million
images:

```powershell
python scripts\distill\train.py ... --preset full --backbone medium `
  --input-size 256 --device cuda --batch-size 64 --seed 20261124
```

## 4. ONNX and offline evaluation

```powershell
python scripts\distill\export.py `
  --checkpoint D:\dupesift-distill\runs\pilot-small-224\checkpoint-latest.pt `
  --output D:\dupesift-distill\models\student-small-224.onnx

python scripts\distill\evaluate.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --teacher-cache D:\dupesift-distill\cache\sscd-disc-mixup `
  --student-model D:\dupesift-distill\models\student-small-224.onnx `
  --device cpu --max-cosine-images 50000 `
  --output D:\dupesift-distill\runs\pilot-small-224\eval.json
```

The report contains teacher/student cosine min/p5/median/mean/p95/max. That
distribution is intentionally reported even though downstream PCA and
thresholds are unchanged. Add `--real-root` to run the exact held-out VCSL/FIVR
pair construction and AUC/zero-FPR operating point from
`measure-student-backbones.py`; add `--synthetic-dir` for the same-background
and black-screen FPR score distributions. Each test is evaluated for the
teacher and student. These full-corpus options are documented but were not run
by the smoke test.

## 5. Fine-tuning the shipped student: QAT INT8 and hard negatives

Both tracks were rejected on 2026-12-18 (QAT INT8 and hard negatives); results and
retry conditions are in `docs/rejected-attempts.md`.
Both start from FP32 weights with `--init-checkpoint` (weights only: new
optimizer, epoch 0, no ImageNet download). Every such fine-tune, FP32 or QAT,
first folds BatchNorm into the convs from the start weights' statistics, so the
FP32 control and the QAT run share one architecture. `--resume` continues the
same run and refuses changed data, loss, `--qat*` or `--hard-negative*` settings.

### Start weights

Use the training checkpoint of the shipped model if it exists. Otherwise rebuild
one from the shipped ONNX; the BN-folded conv weights are copied verbatim and
the parity check against the ONNX must reach cosine >= 0.9999:

```powershell
python scripts\distill\import_onnx.py `
  --onnx vendor\models\student_medium256_ep30_v1.onnx --backbone medium `
  --output D:\dupesift-distill\runs\student-medium256-ep30-imported.pt
```

### QAT (`--qat`)

`qat.py` folds every executed BatchNorm into its conv from the start weights'
statistics, then fake-quantizes to exactly the grid ORT `quantize_static` QDQ
produces: S8 per-channel symmetric weights (`--qat-weight-range reduce` is the
7-bit `reduce_range` grid, the best PTQ format on AVX2 without VNNI; `full` is
+-127), int32 bias at input x weight scale, and U8 activations on the same
tensors ORT quantizes (conv inputs at their producer so residual paths see the
quantized value; conv outputs not followed by a fused activation; the GeM input;
the projection output). Activation ranges come from EMA min/max observers frozen
after `--qat-observer-freeze-step` steps.

```powershell
python scripts\distill\train.py `
  --manifest D:\dupesift-distill\data\pilot-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\sscd-disc-mixup `
  --output-dir D:\dupesift-distill\runs\qat-medium-256 `
  --init-checkpoint D:\dupesift-distill\runs\student-medium256-ep30-imported.pt `
  --backbone medium --input-size 256 --preset full --epochs 3 `
  --learning-rate 1e-5 --qat --device cuda --batch-size 64
```

Train the FP32 control with the same command without `--qat`. Learning rate and
epochs above are starting estimates, not measured settings.

Export writes the folded float graph, then the QDQ model with every quantized
tensor pinned to its trained range (`--range-source observers`; `calibration` is
the PTQ baseline on the same weights). Calibration frames must be real product
frames held out from evaluation:

```powershell
python scripts\distill\export.py `
  --checkpoint D:\dupesift-distill\runs\qat-medium-256\checkpoint-latest.pt `
  --output D:\dupesift-distill\models\qat-medium-256.onnx `
  --qdq-output D:\dupesift-distill\models\qat-medium-256.qdq.onnx `
  --calibration-dir <held-out 256 px 1 fps frames>
```

Observer export requires frozen observers. It fails if any conv/projection stays
float, a trained range is not applied, or ORT CPU does not run every conv as
`QLinearConv`. The QDQ report records the pinned tensor and INT8 layer counts,
agreement with the PyTorch fake-quant and float outputs on the calibration
frames, and ORT's optimized op counts. Gate A2 then compares the QDQ
model with the product FP32 model on other held-out frames:

```powershell
python scripts\distill\compare_models.py `
  --reference vendor\models\student_medium256_ep30_v1.onnx `
  --candidate D:\dupesift-distill\models\qat-medium-256.qdq.onnx `
  --frame-dir <held-out frames> --output D:\dupesift-distill\runs\qat-medium-256\a2.json
```

Pipeline check without training (2026-12-15, product weights, FIVR 357
calibration / VCSL 320 test frames, Ryzen 5 5600G): QDQ vs product FP32 cosine
mean 0.966 (PTQ through ORT calibration on the same weights 0.968, the rejected
PTQ 0.971). QDQ vs the PyTorch simulation agreed at mean 0.992, the same level
as ORT's own int8 kernels vs its QDQ graph semantics (0.992): the untrained
quantized network amplifies rounding flips, which QAT is meant to reduce.

### Hard negatives (`--hard-negatives`)

Talk footage (fixed camera, same speaker) comes from the same audited pipeline
with `--query-set talk` and its own data root. It queries interviews, lectures,
press conferences and panels, keeps at most 3 videos per author, and rejects the
eval talk channels (The Green Interview, Internet Hall of Fame) by name so
training holds them out by channel:

```powershell
python scripts\distill\prepare_video_data.py --query-set talk `
  --data-root D:\dupesift-distill\data-talk `
  --download-root D:\dupesift-distill\download\talk-video `
  --target-frames 20000 --minimum-frames 10000 --max-total-gib 15 --max-file-gib 1.5 `
  --eval-db <every eval corpus DB, as above>
```

Mine same-video (gap >= `--min-gap-sec`) and same-`series` frames the teacher
scores inside a cosine band; above the band they are treated as true repeats
(recurring intros, title cards) and skipped:

```powershell
python scripts\distill\hard_negatives.py `
  --manifest D:\dupesift-distill\data\talk-training.jsonl `
  --cache-dir D:\dupesift-distill\cache\talk-sscd `
  --output D:\dupesift-distill\data\talk-hard-negatives.jsonl
```

`train.py --hard-negatives <jsonl>` adds one negative view per anchor and a
hinge `max(0, cos(anchor, negative) - --hard-negative-margin)` weighted by
`--hard-negative-weight`, plus the negatives' own distillation term
(`--hard-negative-point-weight`). The margin is in the 512-d student space; the
product thresholds apply after PCA-128, so sweep it. Defaults (0.55-0.92 band,
margin 0.5, weight 0.25) are starting estimates. Data needs a commercial-clear
provenance manifest and the evaluation leak filters like any other training row.

## Optional precise-eval hook (not product integration)

```powershell
python scripts\distill\stage_for_precise_eval.py `
  --model models\student-medium-256-ep30.onnx `
  --model-dir D:\dupesift-eval-models\student-medium-256-ep30 `
  --model-id student_medium256_ep30_v1
$env:DUPESIFT_MODEL_DIR = "D:\dupesift-eval-models\student-medium-256-ep30"
.\scripts\dev-env.ps1 eval -ArtifactId <artifact-id> -Corpus synthetic_v2 -RunId <run-id> -Precise -PreciseBackend exact -PreciseSessions 1
```

The staging helper inspects the ONNX input/output contract, copies the ONNX file
and `vendor/models/sscd_pca128_v2.bin` (unless `--no-pca` is passed), and writes
a `model.json` manifest (schema version 1) with SHA-256 digests so the daemon
loads the candidate under its own `model_id` without touching
`vendor/models/model.json`. Product default swap still requires a separate
approved step after threshold recalibration and 4-dataset evaluation.

## Licenses and release decision

- **SSCD:** the current upstream `facebookresearch/sscd-copy-detection`
  `LICENSE` is MIT and the README says the pretrained `sscd_disc_mixup` model
  is published to reproduce its results. The repository history explicitly
  changed `LICENSE` from CC BY-NC 4.0 to MIT in commit `6db4262`
  ("Relicense to MIT") on 2022-07-18. MIT permits commercial use, modification,
  distribution, and sale; preserve Meta's copyright and MIT notice. There is
  no separate weight license notice at the model URLs, so the repo's current
  MIT publication is the available basis, not a noncommercial block. Obtain
  counsel review before a commercial model release if provenance assurances
  beyond that public grant are required.
- **DISC21 / ISC2021:** Meta's `facebookresearch/isc2021` repository states
  CC BY-NC 4.0. It grants sharing/adaptation only for noncommercial purposes
  and requires attribution, license notice, and modification indication.
  Although 1M untransformed training images are useful, training a student to
  ship with a commercial app on this corpus is not a cleared release path.
  Use DISC21 only for noncommercial research/pilot work unless separate
  permission is obtained. For an MIT-app commercial candidate, use frames
  with explicit permissive provenance (prefer CC0/CC-BY plus recorded rights),
  a self-supervised model trained without SSCD, or a permissively licensed
  teacher whose data and model provenance have been reviewed. The 5,000-image
  pilot slice is validation-only and excluded from released-student training.
- **MobileNetV4/timm:** `pytorch-image-models` is Apache-2.0. The Hugging Face
  model cards for
  `timm/mobilenetv4_conv_small.e2400_r224_in1k` and
  `timm/mobilenetv4_conv_medium.e500_r256_in1k` declare `apache-2.0`, and
  identify ImageNet-1k training. Preserve the Apache license, copyright and
  notices for distributed ONNX/checkpoint files and mark model-specific
  changes. Apache-2.0 is compatible with an MIT application, but it is not
  itself MIT.
- **Training-data conclusion:** even with an MIT teacher, do not market or
  ship a student trained from DISC21 as commercially licensed without legal
  review. The permissive alternative is to keep the SSCD teacher and use only
  commercial-cleared/unlabeled video frames, or replace SSCD with a
  self-supervised teacher trained on that corpus.

Primary sources are the SSCD README/LICENSE and license-history commit, the
ISC2021 README/LICENSE and CC BY-NC 4.0 legal code, the timm Apache-2.0 LICENSE,
and the two Hugging Face model cards. This is provenance documentation, not
legal advice.

Primary-source links:

- <https://github.com/facebookresearch/sscd-copy-detection/blob/main/LICENSE>
- <https://github.com/facebookresearch/sscd-copy-detection/blob/main/README.md>
- <https://github.com/facebookresearch/sscd-copy-detection/commit/6db4262c5d7896417d6d4d3737a0393ff7726201>
- <https://github.com/facebookresearch/isc2021/blob/main/README.md>
- <https://github.com/facebookresearch/isc2021/blob/main/LICENSE>
- <https://creativecommons.org/licenses/by-nc/4.0/>
- <https://github.com/huggingface/pytorch-image-models/blob/main/LICENSE>
- <https://huggingface.co/timm/mobilenetv4_conv_small.e2400_r224_in1k>
- <https://huggingface.co/timm/mobilenetv4_conv_medium.e500_r256_in1k>

## CPU smoke test

```powershell
python scripts\distill\make_smoke_data.py --output-dir D:\dupesift-distill\smoke\data
python scripts\distill\cache_teacher.py `
  --manifest D:\dupesift-distill\smoke\data\manifest.jsonl `
  --cache-dir D:\dupesift-distill\smoke\cache `
  --teacher-model vendor\models\files\sscd_disc_mixup.onnx `
  --device cpu --batch-size 8
python scripts\distill\train.py `
  --manifest D:\dupesift-distill\smoke\data\manifest.jsonl `
  --cache-dir D:\dupesift-distill\smoke\cache `
  --output-dir D:\dupesift-distill\smoke\run `
  --preset smoke --device cpu --num-workers 0 --batch-size 8
python scripts\distill\export.py `
  --checkpoint D:\dupesift-distill\smoke\run\checkpoint-latest.pt `
  --output D:\dupesift-distill\smoke\student.onnx
python scripts\distill\evaluate.py `
  --manifest D:\dupesift-distill\smoke\data\manifest.jsonl `
  --teacher-cache D:\dupesift-distill\smoke\cache `
  --student-model D:\dupesift-distill\smoke\student.onnx `
  --device cpu --output D:\dupesift-distill\smoke\eval.json
```

The standard pilot may download about 15GiB, all under
`D:\dupesift-distill`. The preparation script requires a raised budget before
a larger run; this task does not authorize one. Unit tests do not fetch weights:

```powershell
python -m unittest discover -s scripts\distill\tests -v
```
