//! Referee Forge core: an adversarial reviewer ⇄ author loop for research papers,
//! driven by local coding-agent CLIs (Claude Code, Antigravity, Codex) or an LLM API.

pub mod agent;
pub mod catalog;
pub mod config;
pub mod engine;
pub mod finalize;
pub mod prompts;
pub mod review;
pub mod platform;
pub mod session;
pub mod text;
pub mod util;

pub use agent::{AgentEvent, CancelToken, EventKind, Role};
pub use config::{AgentKind, AgentSpec, ApiConfig, ApiFlavor, ApiPreset, API_PRESETS, OutputLanguage, Permission, SessionConfig};
pub use engine::{Command, EngineEvent, EngineHandle, StepUsage, TimedEvent};
pub use session::{Session, SessionMeta, SessionStatus};
