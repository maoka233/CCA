use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationPhase {
    Prepare,
    Validate,
    Commit,
    VerifyRuntime,
    Recover,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    Running,
    Waiting,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationEvent {
    pub operation_id: Uuid,
    pub service: String,
    pub phase: OperationPhase,
    pub state: OperationState,
    pub message: String,
    pub completed_steps: Option<u32>,
    pub total_steps: Option<u32>,
    pub cancellable: bool,
}

impl OperationEvent {
    pub fn started(service: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            operation_id: Uuid::new_v4(),
            service: service.into(),
            phase: OperationPhase::Prepare,
            state: OperationState::Running,
            message: message.into(),
            completed_steps: Some(0),
            total_steps: None,
            cancellable: true,
        }
    }
}
