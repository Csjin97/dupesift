"""Memory-bank relational-loss and batch-probe unit tests."""

from __future__ import annotations

from pathlib import Path
import sys
import unittest

import torch
import torch.nn.functional as F

DISTILL = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DISTILL))

from memory_bank import EmbeddingMemoryBank
from train import distillation_losses, probe_batch_sizes, relational_loss


def normalized_rows(rows: int, dims: int = 8, seed: int = 1) -> torch.Tensor:
    generator = torch.Generator()
    generator.manual_seed(seed)
    return F.normalize(torch.randn((rows, dims), generator=generator), dim=1)


class MemoryBankTests(unittest.TestCase):
    def test_fifo_keeps_only_recent_capacity_rows(self):
        bank = EmbeddingMemoryBank(3, 2, torch.device("cpu"))
        teacher = torch.tensor([[1.0, 0.0], [2.0, 0.0], [3.0, 0.0], [4.0, 0.0]])
        student = teacher + 10.0
        bank.update(teacher, student)
        state = bank.state_dict()
        self.assertEqual(state["count"], 3)
        self.assertEqual(state["cursor"], 0)
        self.assertEqual(
            set(tuple(row.tolist()) for row in state["teacher"]),
            {(2.0, 0.0), (3.0, 0.0), (4.0, 0.0)},
        )
        restored = EmbeddingMemoryBank(3, 2, torch.device("cpu"))
        restored.load_state_dict(state)
        torch.testing.assert_close(restored.teacher, bank.teacher)
        torch.testing.assert_close(restored.student, bank.student)

    def test_empty_bank_preserves_in_batch_relational_loss(self):
        student = normalized_rows(4, seed=2)
        teacher = normalized_rows(4, seed=3)
        without_bank, metrics = relational_loss(student, teacher, None)
        empty_bank = EmbeddingMemoryBank(8, 8, torch.device("cpu"))
        with_bank, bank_metrics = relational_loss(student, teacher, empty_bank)
        mask = ~torch.eye(4, dtype=torch.bool)
        expected = F.mse_loss(
            (student @ student.T)[mask], (teacher @ teacher.T)[mask]
        )
        torch.testing.assert_close(with_bank, without_bank)
        torch.testing.assert_close(with_bank, expected)
        self.assertEqual(metrics["total_pairs"], 12)
        self.assertEqual(bank_metrics["total_pairs"], 12)
        self.assertEqual(bank_metrics["bank_pairs"], 0)

    def test_full_bank_adds_cross_matrix_pairs_to_mse(self):
        student = normalized_rows(2, seed=4)
        teacher = normalized_rows(2, seed=5)
        bank = EmbeddingMemoryBank(3, 8, torch.device("cpu"))
        bank.update(normalized_rows(3, seed=6), normalized_rows(3, seed=7))
        loss, metrics = relational_loss(student, teacher, bank)
        mask = ~torch.eye(2, dtype=torch.bool)
        current_error = (
            (student @ student.T - teacher @ teacher.T)[mask].square().sum()
        )
        bank_teacher, bank_student = bank.valid_entries()
        bank_error = (
            student @ bank_student.T - teacher @ bank_teacher.T
        ).square().sum()
        expected = (current_error + bank_error) / (2 + 6)
        torch.testing.assert_close(loss, expected)
        self.assertEqual(metrics["bank_filled"], 3)
        self.assertEqual(metrics["bank_pairs"], 6)
        self.assertEqual(metrics["total_pairs"], 8)

    def test_distillation_default_no_bank_matches_disabled_bank(self):
        student = normalized_rows(4)
        teacher = normalized_rows(4, seed=8)
        valid = torch.zeros(2, dtype=torch.bool)
        arguments = {
            "temporal_valid": valid,
            "temporal_start": 2,
            "cosine_weight": 1.0,
            "mse_weight": 0.1,
            "relational_weight": 0.5,
            "temporal_weight": 0.25,
        }
        no_bank_loss, _ = distillation_losses(student, teacher, **arguments)
        disabled = EmbeddingMemoryBank(0, 8, torch.device("cpu"))
        disabled_loss, metrics = distillation_losses(
            student, teacher, memory_bank=disabled, **arguments
        )
        torch.testing.assert_close(disabled_loss, no_bank_loss)
        self.assertEqual(metrics["bank_pairs"], 0)
        self.assertEqual(metrics["bank_filled"], 0)

    def test_batch_probe_reports_largest_completed_size_and_timing(self):
        class TinyDescriptor(torch.nn.Module):
            def __init__(self):
                super().__init__()
                self.projection = torch.nn.Linear(3, 8)

            def forward(self, image):
                pooled = image.mean(dim=(2, 3))
                return F.normalize(self.projection(pooled), dim=1)

        original_dims = __import__("train").EMBEDDING_DIMS
        __import__("train").EMBEDDING_DIMS = 8
        try:
            report = probe_batch_sizes(
                model=TinyDescriptor(),
                device=torch.device("cpu"),
                input_size=2,
                max_batch=3,
                steps=1,
                seed=11,
                memory_bank=EmbeddingMemoryBank(2, 8, torch.device("cpu")),
            )
        finally:
            __import__("train").EMBEDDING_DIMS = original_dims
        self.assertEqual(report["largest"]["batch_size"], 3)
        self.assertGreater(report["largest"]["step_ms_mean"], 0.0)
        self.assertEqual(
            [attempt["batch_size"] for attempt in report["attempts"]],
            [1, 2, 3],
        )


if __name__ == "__main__":
    unittest.main()
