"""FIFO teacher/student descriptor bank for relational distillation."""

from __future__ import annotations

import torch
from torch.nn import functional as F


class EmbeddingMemoryBank:
    def __init__(self, capacity: int, dims: int, device: torch.device):
        if capacity < 0:
            raise ValueError("memory-bank capacity must be non-negative")
        if dims < 1:
            raise ValueError("memory-bank dimensions must be positive")
        self.capacity = capacity
        self.dims = dims
        self.device = torch.device(device)
        self.teacher = torch.empty(
            (capacity, dims), dtype=torch.float32, device=self.device
        )
        self.student = torch.empty(
            (capacity, dims), dtype=torch.float32, device=self.device
        )
        self.count = 0
        self.cursor = 0

    @property
    def enabled(self) -> bool:
        return self.capacity > 0

    def valid_entries(self) -> tuple[torch.Tensor, torch.Tensor]:
        if self.count == 0:
            return self.teacher[:0], self.student[:0]
        return self.teacher[: self.count], self.student[: self.count]

    def update(self, teacher: torch.Tensor, student: torch.Tensor) -> None:
        if not self.enabled:
            return
        if teacher.shape != student.shape or teacher.ndim != 2:
            raise ValueError(
                f"teacher/student shapes must be equal rank-2 tensors, got "
                f"{teacher.shape} and {student.shape}"
            )
        if teacher.shape[1] != self.dims:
            raise ValueError(
                f"memory bank expects {self.dims}-d embeddings, got {teacher.shape[1]}"
            )
        teacher = teacher.detach().to(self.device, dtype=torch.float32)
        student = student.detach().to(self.device, dtype=torch.float32)
        if teacher.shape[0] >= self.capacity:
            teacher = teacher[-self.capacity :]
            student = student[-self.capacity :]
        rows = teacher.shape[0]
        if rows == 0:
            return
        first = min(rows, self.capacity - self.cursor)
        destination = slice(self.cursor, self.cursor + first)
        self.teacher[destination].copy_(teacher[:first])
        self.student[destination].copy_(student[:first])
        second = rows - first
        if second:
            self.teacher[:second].copy_(teacher[first:])
            self.student[:second].copy_(student[first:])
        self.cursor = (self.cursor + rows) % self.capacity
        self.count = min(self.capacity, self.count + rows)

    def cross_relational_squared_error(
        self, student: torch.Tensor, teacher: torch.Tensor
    ) -> tuple[torch.Tensor, int]:
        if not self.count:
            return student.sum() * 0.0, 0
        bank_teacher, bank_student = self.valid_entries()
        student_similarity = student @ bank_student.T
        teacher_similarity = F.normalize(teacher, dim=1, eps=1e-7) @ bank_teacher.T
        difference = student_similarity - teacher_similarity
        return difference.square().sum(), int(difference.numel())

    def state_dict(self) -> dict[str, torch.Tensor | int]:
        teacher, student = self.valid_entries()
        return {
            "capacity": self.capacity,
            "dims": self.dims,
            "count": self.count,
            "cursor": self.cursor,
            "teacher": teacher.detach().cpu().clone(),
            "student": student.detach().cpu().clone(),
        }

    def load_state_dict(self, state: dict) -> None:
        if state is None:
            return
        if int(state["capacity"]) != self.capacity or int(state["dims"]) != self.dims:
            raise ValueError("memory-bank checkpoint shape differs from the run configuration")
        count = int(state["count"])
        cursor = int(state["cursor"])
        if count < 0 or count > self.capacity or cursor < 0 or cursor >= max(self.capacity, 1):
            raise ValueError("memory-bank checkpoint cursor/count is invalid")
        teacher = torch.as_tensor(state["teacher"], dtype=torch.float32)
        student = torch.as_tensor(state["student"], dtype=torch.float32)
        if teacher.shape != (count, self.dims) or student.shape != teacher.shape:
            raise ValueError("memory-bank checkpoint tensors do not match count/dims")
        if count:
            self.teacher[:count].copy_(teacher.to(self.device))
            self.student[:count].copy_(student.to(self.device))
        self.count = count
        self.cursor = cursor
