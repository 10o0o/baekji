pub mod agent;
pub mod approval;
pub mod async_bash;
pub mod checkpoint;
pub mod compaction;
pub mod hooks;
pub mod prompt;
pub mod question;
pub mod shadow_verify;
pub mod skills;
mod tool_exec;

pub use agent::{AgentKernel, KernelRunReport, KernelTelemetry, VerifyState};
pub use approval::{
    ApprovalDecision, ApprovalGate, ApprovalRequest, BashExecPlan, PermissionRules,
};
pub use async_bash::{AsyncBashManager, CompletedBgJob, RunOrDetachOutcome};
pub use checkpoint::{CheckpointStack, TurnCheckpoint};
pub use compaction::{CompactionPlan, compact_history, estimate_messages_tokens, plan_compaction};
pub use hooks::HookRunner;
pub use prompt::build_system_prompt;
pub use question::{
    UserQuestion, UserQuestionAnswer, UserQuestionOption, UserQuestionRequest,
    ask_user_tool_definition,
};
pub use shadow_verify::ShadowVerifier;
pub use skills::{SkillIndex, SkillMeta};
