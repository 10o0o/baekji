pub mod agent;
pub mod approval;
pub mod async_bash;
pub mod checkpoint;
pub mod compaction;
pub mod hooks;
pub mod prompt;
pub mod question;
pub mod skills;
mod tool_exec;

pub use agent::{AgentKernel, KernelRunReport, KernelTelemetry, ResumedSessionInfo, VerifyState};
pub use approval::{
    ApprovalDecision, ApprovalGate, ApprovalRequest, BashExecPlan, PermissionRules,
};
pub use async_bash::{AsyncBashManager, CompletedBgJob, RunOrDetachOutcome};
pub use checkpoint::{CheckpointStack, TurnCheckpoint};
pub use compaction::{
    CompactionPlan, cap_wire_tool_images, compact_history, estimate_messages_tokens,
    plan_compaction, strip_images_for_text_only,
};
pub use hooks::HookRunner;
pub use prompt::{
    DEFAULT_SKILL_INDEX_MAX_BYTES, InstructionLayer, InstructionReport,
    LOCAL_INSTRUCTIONS_MAX_BYTES, LoadedInstruction, PROJECT_INSTRUCTIONS_MAX_BYTES,
    USER_INSTRUCTIONS_MAX_BYTES, build_system_prompt, build_system_prompt_with_context,
    build_system_prompt_with_skills, collect_instructions, default_user_instruction_candidates,
};
pub use question::{
    UserQuestion, UserQuestionAnswer, UserQuestionOption, UserQuestionRequest,
    ask_user_tool_definition,
};
pub use skills::{SkillIndex, SkillMeta};
