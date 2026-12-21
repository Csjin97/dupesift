//! 실행기 공통 생존·실패 상태 및 접수 결과 타입.

/// 실행기 생존·생명주기 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutorState {
    /// 정상 동작 가능 / 대기 중
    Ready,
    /// 중단·종료 중 (새 작업 접수 거부)
    Stopping,
    /// 비정상 종료 / 패닉 / 복구 불가능한 실패
    Failed,
}

/// 실행기의 현재 생존·실패 보고 스냅샷.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorStatus {
    pub state: ExecutorState,
    pub last_error: Option<String>,
}

impl ExecutorStatus {
    #[must_use]
    pub fn ready() -> Self {
        Self {
            state: ExecutorState::Ready,
            last_error: None,
        }
    }

    #[must_use]
    pub fn stopping() -> Self {
        Self {
            state: ExecutorState::Stopping,
            last_error: None,
        }
    }

    #[must_use]
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            state: ExecutorState::Failed,
            last_error: Some(error.into()),
        }
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.state == ExecutorState::Ready
    }

    #[must_use]
    pub fn is_stopping(&self) -> bool {
        self.state == ExecutorState::Stopping
    }

    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.state == ExecutorState::Failed
    }
}

/// 실행기 작업 접수(submit/enqueue) 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitResult<T = ()> {
    /// 작업이 성공적으로 실행기에 접수됨
    Accepted(T),
    /// 실행기가 중단·종료 중이어서 접수 거부됨
    Stopping,
    /// 실행기가 실패·사망 상태여서 접수 거부됨
    Failed(String),
}

impl<T> SubmitResult<T> {
    #[must_use]
    pub fn is_accepted(&self) -> bool {
        matches!(self, Self::Accepted(_))
    }

    #[must_use]
    pub fn is_stopping(&self) -> bool {
        matches!(self, Self::Stopping)
    }

    #[must_use]
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub fn ok(self) -> Option<T> {
        match self {
            Self::Accepted(value) => Some(value),
            _ => None,
        }
    }

    /// Result 형태로 변환합니다. `Accepted`는 `Ok`, `Stopping`/`Failed`는 `Err(dupesift_core::Error)`.
    pub fn into_result(self) -> dupesift_core::Result<T> {
        match self {
            Self::Accepted(val) => Ok(val),
            Self::Stopping => Err(dupesift_core::Error::Cancelled),
            Self::Failed(reason) => Err(dupesift_core::Error::Database(reason)),
        }
    }
}
