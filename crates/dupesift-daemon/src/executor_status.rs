#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutorState {

    Ready,

    Stopping,

    Failed,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitResult<T = ()> {

    Accepted(T),

    Stopping,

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

    pub fn into_result(self) -> dupesift_core::Result<T> {
        match self {
            Self::Accepted(val) => Ok(val),
            Self::Stopping => Err(dupesift_core::Error::Cancelled),
            Self::Failed(reason) => Err(dupesift_core::Error::Database(reason)),
        }
    }
}
