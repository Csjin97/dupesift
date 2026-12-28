"""End-to-end CPU smoke: FP32 run -> QAT + hard-negative fine-tune -> resume checks."""

from __future__ import annotations

import gc
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

import numpy as np
import torch
from PIL import Image

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from common import PREPROCESS_VERSION, sha256
from model import StudentDescriptor, load_checkpoint_model
from qat import is_qat_model, observers_frozen
import train


def make_fixture(root: Path) -> tuple[Path, Path, Path]:
    rows = []
    for shot in range(2):
        for second in (0, 2, 90, 92):
            name = f"s{shot}-{second}.png"
            Image.new("RGB", (32, 24), (shot * 90 + second, 60, 180)).save(root / name)
            rows.append(
                {
                    "id": f"s{shot}-{second}",
                    "path": name,
                    "shot": f"shot-{shot}",
                    "time_sec": second,
                    "commercial_use_allowed": True,
                }
            )
    manifest = root / "manifest.jsonl"
    manifest.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
    cache = root / "cache"
    cache.mkdir()
    values = np.random.default_rng(4).normal(size=(len(rows), 512)).astype(np.float32)
    values /= np.linalg.norm(values, axis=1, keepdims=True)
    np.save(cache / "shard-00000.npy", values)
    (cache / "metadata.json").write_text(
        json.dumps(
            {
                "manifest_sha256": sha256(manifest),
                "preprocessing_version": PREPROCESS_VERSION,
                "dims": 512,
                "shard_size": 4096,
                "count": len(rows),
            }
        ),
        encoding="utf-8",
    )
    pairs = root / "pairs.jsonl"
    pairs.write_text(
        "".join(
            json.dumps({"anchor": f"s{shot}-0", "negative": f"s{shot}-90"}) + "\n"
            for shot in range(2)
        ),
        encoding="utf-8",
    )
    return manifest, cache, pairs


def run(argv: list[str]) -> dict:
    with mock.patch.object(sys, "argv", ["train.py", *argv]):
        return train.train(train.parse_args())


class FineTuneSmokeTests(unittest.TestCase):
    def test_qat_hard_negative_fine_tune_from_fp32_checkpoint(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache, pairs = make_fixture(root)
            common = [
                "--manifest", str(manifest), "--cache-dir", str(cache),
                "--preset", "smoke", "--device", "cpu", "--num-workers", "0",
                # One batch per epoch: last_metrics then always covers both anchors.
                "--batch-size", "8", "--input-size", "224", "--memory-bank-size", "0",
                "--checkpoint-every", "0", "--log-every", "1000",
            ]
            # An FP32 "trained" checkpoint without downloading ImageNet weights.
            init = root / "fp32" / "checkpoint-latest.pt"
            init.parent.mkdir()
            torch.save(
                {
                    "model": StudentDescriptor("small", pretrained=False).state_dict(),
                    "config": {"backbone": "small", "input_size": 224, "output_dims": 512},
                },
                init,
            )
            fp32 = {"checkpoint": str(init)}
            qat_dir = root / "qat"
            with mock.patch("model.timm.create_model", wraps=__import__("timm").create_model) as create:
                result = run(
                    [
                        *common, "--output-dir", str(qat_dir), "--no-attacks",
                        "--init-checkpoint", fp32["checkpoint"], "--qat",
                        "--qat-observer-freeze-step", "1",
                        "--hard-negatives", str(pairs),
                        "--hard-negative-margin", "-1.0",
                    ]
                )
            # Fine-tuning never downloads ImageNet weights.
            self.assertTrue(all(not call.kwargs.get("pretrained") for call in create.call_args_list))
            self.assertIn("negative_pairs", result["last_metrics"])
            payload = torch.load(result["checkpoint"], map_location="cpu", weights_only=False)
            config = payload["config"]
            self.assertEqual(config["init_checkpoint"], "checkpoint-latest.pt")
            self.assertEqual(config["qat"]["weight_range"], "reduce")
            self.assertEqual(config["hard_negatives"]["pairs"], 2)
            model, _ = load_checkpoint_model(Path(result["checkpoint"]), device=torch.device("cpu"))
            self.assertTrue(is_qat_model(model))
            self.assertTrue(observers_frozen(model))

            self.assertTrue(config["bn_folded"])
            self.assertGreater(result["last_metrics"]["negative_pairs"], 0)
            # Shared reports carry names and hashes, never local paths.
            self.assertEqual(config["manifest"], "manifest.jsonl")
            self.assertNotIn(str(root), json.dumps(config))
            self.assertNotIn(root.as_posix(), json.dumps(config))

            # Resuming with the run's objective changed must fail clearly, not on
            # key mismatch or by silently training something else.
            qat_resume = [
                *common, "--output-dir", str(qat_dir), "--no-attacks",
                "--resume", result["checkpoint"], "--qat",
                "--qat-observer-freeze-step", "1",
                "--hard-negatives", str(pairs), "--hard-negative-margin", "-1.0",
            ]
            without_qat = [arg for arg in qat_resume if arg not in ("--qat",)]
            with self.assertRaisesRegex(ValueError, r"settings differ: .*'qat'"):
                run(without_qat)
            without_negatives = qat_resume[: qat_resume.index("--hard-negatives")]
            with self.assertRaisesRegex(ValueError, r"settings differ: .*'hard_negatives'"):
                run(without_negatives)
            # A re-cached teacher in the same folder, or a pair list edited under the same
            # file name and pair count, is a different objective as well.
            metadata_path = cache / "metadata.json"
            original_metadata = metadata_path.read_text(encoding="utf-8")
            metadata = json.loads(original_metadata)
            metadata["model_sha256"] = "0" * 64
            metadata_path.write_text(json.dumps(metadata), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, r"settings differ: .*'teacher_model_sha256'"):
                run(qat_resume)
            metadata_path.write_text(original_metadata, encoding="utf-8")
            original_pairs = pairs.read_text(encoding="utf-8")
            pairs.write_text(
                "".join(
                    json.dumps({"anchor": f"s{shot}-0", "negative": f"s{shot}-92"}) + "\n"
                    for shot in range(2)
                ),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, r"settings differ: .*'hard_negatives_sha256'"):
                run(qat_resume)
            pairs.write_text(original_pairs, encoding="utf-8")
            # The same settings continue the run and keep its origin.
            resumed = run([*qat_resume, "--epochs", "2"])
            self.assertGreater(resumed["global_step"], result["global_step"])
            self.assertGreater(resumed["last_metrics"]["negative_pairs"], 0)
            resumed_config = torch.load(
                resumed["checkpoint"], map_location="cpu", weights_only=False
            )["config"]
            self.assertEqual(resumed_config["init_checkpoint"], "checkpoint-latest.pt")
            with self.assertRaises(SystemExit):
                run([*common, "--output-dir", str(root / "bad"), "--qat"])

            # Pairs naming rows outside the training set are an error unless
            # --max-images really cut rows (every preset sets max_images).
            stray = root / "stray.jsonl"
            stray.write_text(
                json.dumps({"anchor": "s0-0", "negative": "s0-90"}) + "\n"
                + json.dumps({"anchor": "s0-0", "negative": "missing"}) + "\n",
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "outside the training set"):
                run(
                    [
                        *common, "--output-dir", str(root / "stray"),
                        "--init-checkpoint", fp32["checkpoint"],
                        "--hard-negatives", str(stray),
                    ]
                )
            gc.collect()

    def test_non_boolean_commercial_flag_is_refused_before_training(self):
        # `is False` let the string "false" (or a missing flag) through to release training.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache, _ = make_fixture(root)
            for value in ("false", None):
                rows = [json.loads(line) for line in manifest.read_text().splitlines()]
                for row in rows:
                    row.pop("commercial_use_allowed", None)
                    if value is not None:
                        row["commercial_use_allowed"] = value
                manifest.write_text(
                    "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
                )
                metadata_path = cache / "metadata.json"
                metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
                metadata["manifest_sha256"] = sha256(manifest)
                metadata_path.write_text(json.dumps(metadata), encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "commercial_use_allowed"):
                    run(
                        [
                            "--manifest", str(manifest), "--cache-dir", str(cache),
                            "--preset", "smoke", "--device", "cpu", "--num-workers", "0",
                            "--output-dir", str(root / "out"),
                        ]
                    )

    def test_fp32_fine_tune_folds_batch_norm_and_keeps_start_weights(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, cache, _ = make_fixture(root)
            start = StudentDescriptor("small", pretrained=False).eval()
            init = root / "init.pt"
            torch.save(
                {
                    "model": start.state_dict(),
                    "config": {"backbone": "small", "input_size": 224, "output_dims": 512},
                },
                init,
            )
            result = run(
                [
                    "--manifest", str(manifest), "--cache-dir", str(cache),
                    "--preset", "smoke", "--device", "cpu", "--num-workers", "0",
                    "--batch-size", "4", "--input-size", "224", "--memory-bank-size", "0",
                    "--checkpoint-every", "0", "--log-every", "1000",
                    "--output-dir", str(root / "fp32"), "--no-attacks",
                    "--init-checkpoint", str(init), "--learning-rate", "0",
                    "--weight-decay", "0",
                ]
            )
            # With no weight update the fine-tuned model must equal its start:
            # train-mode BatchNorm would have renormalized it (and an import_onnx
            # checkpoint's identity BatchNorms would collapse it).
            fine_tuned, payload = load_checkpoint_model(
                Path(result["checkpoint"]), device=torch.device("cpu")
            )
            self.assertTrue(payload["config"]["bn_folded"])
            inputs = torch.randn((2, 3, 224, 224), generator=torch.Generator().manual_seed(9))
            with torch.no_grad():
                torch.testing.assert_close(fine_tuned(inputs), start(inputs), atol=1e-4, rtol=1e-3)
            gc.collect()


if __name__ == "__main__":
    unittest.main()
