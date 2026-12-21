// Copyright 2026 Ast Rin
// SPDX-License-Identifier: Apache-2.0

use crate::InvocationId;
use serde::{Deserialize, Serialize};

/// 模型尝试或步骤的停止原因。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case", from = "StopCauseWire")]
pub enum StopCause {
    ProviderError { retryable: bool },
    Cancelled,
    Deadline,
    OutputLimit,
    InvalidBatch,
    ProcessExit,
    InvocationIndeterminate { invocation_id: InvocationId },
    ModelStepLimit,
}

#[derive(Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case", deny_unknown_fields)]
enum StopCauseWire {
    ProviderError { retryable: bool },
    Cancelled {},
    Deadline {},
    OutputLimit {},
    InvalidBatch {},
    ProcessExit {},
    InvocationIndeterminate { invocation_id: InvocationId },
    ModelStepLimit {},
}

impl From<StopCauseWire> for StopCause {
    fn from(wire: StopCauseWire) -> Self {
        match wire {
            StopCauseWire::ProviderError { retryable } => Self::ProviderError { retryable },
            StopCauseWire::Cancelled {} => Self::Cancelled,
            StopCauseWire::Deadline {} => Self::Deadline,
            StopCauseWire::OutputLimit {} => Self::OutputLimit,
            StopCauseWire::InvalidBatch {} => Self::InvalidBatch,
            StopCauseWire::ProcessExit {} => Self::ProcessExit,
            StopCauseWire::InvocationIndeterminate { invocation_id } => {
                Self::InvocationIndeterminate { invocation_id }
            }
            StopCauseWire::ModelStepLimit {} => Self::ModelStepLimit,
        }
    }
}

impl StopCause {
    /// 是否属于单次模型请求尝试；调用不确定与步骤上限仅属于步骤级原因。
    pub fn is_attempt_cause(&self) -> bool {
        !matches!(
            self,
            Self::InvocationIndeterminate { .. } | Self::ModelStepLimit
        )
    }
}
