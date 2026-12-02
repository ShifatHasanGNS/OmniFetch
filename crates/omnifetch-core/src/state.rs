use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::OmniError;
use crate::types::TaskId;

/// Explicit lifecycle states for a download task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TaskState {
    Queued,
    Scheduled,
    Probing,
    Downloading,
    Paused,
    PostProcessing,
    Seeding,
    WaitingAuth,
    ExpiredUrl,
    Completed,
    Failed,
    Cancelled,
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl TaskState {
    /// Returns `true` if transitioning from `self` to `next` is valid.
    ///
    /// Terminal states (`Completed`, `Cancelled`) cannot transition further;
    /// `Failed` may transition back to `Queued` on explicit user retry.
    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return false;
        }
        match self {
            Self::Queued => matches!(
                next,
                Self::Scheduled | Self::Probing | Self::Paused | Self::Cancelled | Self::Failed
            ),
            Self::Scheduled => matches!(next, Self::Queued | Self::Probing | Self::Cancelled),
            Self::Probing => matches!(
                next,
                Self::Downloading
                    | Self::Paused
                    | Self::WaitingAuth
                    | Self::ExpiredUrl
                    | Self::Failed
                    | Self::Cancelled
            ),
            Self::Downloading => matches!(
                next,
                Self::Paused
                    | Self::PostProcessing
                    | Self::Seeding
                    | Self::Completed
                    | Self::WaitingAuth
                    | Self::ExpiredUrl
                    | Self::Failed
                    | Self::Cancelled
            ),
            Self::Paused => matches!(next, Self::Queued | Self::Probing | Self::Cancelled),
            Self::PostProcessing => {
                matches!(next, Self::Completed | Self::Failed | Self::Cancelled)
            }
            Self::Seeding => matches!(next, Self::Paused | Self::Completed | Self::Cancelled),
            Self::WaitingAuth | Self::ExpiredUrl => {
                matches!(
                    next,
                    Self::Queued | Self::Probing | Self::Cancelled | Self::Failed
                )
            }
            Self::Failed => matches!(next, Self::Queued | Self::Cancelled),
            Self::Completed | Self::Cancelled => false,
        }
    }

    /// Transitions `self` to `next`, returning an error on invalid transitions.
    pub fn transition(&mut self, next: Self) -> Result<(), OmniError> {
        if !self.can_transition_to(next) {
            return Err(OmniError::InvalidStateTransition {
                from: self.to_string(),
                to: next.to_string(),
            });
        }
        *self = next;
        Ok(())
    }
}

/// Real-time progress snapshot emitted by downloaders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskProgress {
    pub task_id: TaskId,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    pub active_connections: u16,
}

/// Runtime-agnostic events emitted by `OmniFetchEngine` over a `flume` channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EngineEvent {
    StateChanged {
        task_id: TaskId,
        from: TaskState,
        to: TaskState,
    },
    Progress(TaskProgress),
    PageScanDiscovered {
        task_id: TaskId,
        matched_count: usize,
        total_scanned_count: usize,
    },
    PostProcessProgress {
        task_id: TaskId,
        step_name: String,
        percent: f32,
    },
    Warning {
        task_id: TaskId,
        message: String,
    },
    Completed {
        task_id: TaskId,
        output_path: String,
    },
    Failed {
        task_id: TaskId,
        error_message: String,
        retryable: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::TaskState;

    #[test]
    fn valid_happy_path_transitions_succeed() {
        let mut state = TaskState::Queued;
        assert!(state.transition(TaskState::Probing).is_ok());
        assert!(state.transition(TaskState::Downloading).is_ok());
        assert!(state.transition(TaskState::PostProcessing).is_ok());
        assert!(state.transition(TaskState::Completed).is_ok());
        assert_eq!(state, TaskState::Completed);
    }

    #[test]
    fn terminal_and_self_transitions_are_rejected() {
        let mut completed = TaskState::Completed;
        assert!(completed.transition(TaskState::Queued).is_err());
        assert!(completed.transition(TaskState::Completed).is_err());

        let mut queued = TaskState::Queued;
        assert!(queued.transition(TaskState::Completed).is_err());
        assert!(queued.transition(TaskState::Queued).is_err());
    }

    #[test]
    fn failed_task_can_be_retried_or_cancelled() {
        let mut state = TaskState::Failed;
        assert!(state.transition(TaskState::Queued).is_ok());
        assert!(state.transition(TaskState::Cancelled).is_ok());
        assert!(state.transition(TaskState::Queued).is_err());
    }
}
