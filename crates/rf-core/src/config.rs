//! Session and agent configuration.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Which program drives an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    /// Claude Code CLI (`claude -p`).
    ClaudeCode,
    /// Google Antigravity CLI (`agy -p`).
    Antigravity,
    /// OpenAI Codex CLI (`codex exec`).
    Codex,
    /// pi coding agent (`pi -p --mode json`), any provider pi supports.
    /// Has no permission system of its own, so it runs inside bubblewrap.
    Pi,
    /// OpenCode (`opencode run --format json`), any provider OpenCode supports.
    /// Doesn't ask before running commands, so it runs inside bubblewrap too.
    OpenCode,
    /// Direct LLM API with a built-in tool loop (read/write files, run Python).
    Api,
}

impl AgentKind {
    pub const ALL: [AgentKind; 6] = [
        AgentKind::ClaudeCode,
        AgentKind::Antigravity,
        AgentKind::Codex,
        AgentKind::Pi,
        AgentKind::OpenCode,
        AgentKind::Api,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "Claude Code",
            AgentKind::Antigravity => "Antigravity (agy)",
            AgentKind::Codex => "Codex",
            AgentKind::Pi => "pi",
            AgentKind::OpenCode => "OpenCode",
            AgentKind::Api => "API",
        }
    }

    /// Executable name for CLI agents.
    pub fn binary(self) -> Option<&'static str> {
        match self {
            AgentKind::ClaudeCode => Some("claude"),
            AgentKind::Antigravity => Some("agy"),
            AgentKind::Codex => Some("codex"),
            AgentKind::Pi => Some("pi"),
            AgentKind::OpenCode => Some("opencode"),
            AgentKind::Api => None,
        }
    }

    /// Whether this agent can be used on this machine right now.
    pub fn available(self) -> bool {
        match self.binary() {
            Some(bin) => crate::util::which(bin).is_some(),
            None => true,
        }
    }
}

/// Wire format of an API backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiFlavor {
    /// `POST {base}/chat/completions` (DeepSeek, OpenAI, OpenRouter, vLLM, Ollama, ...).
    OpenAiCompatible,
    /// `POST {base}/v1/messages` (Anthropic Claude API).
    Anthropic,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiConfig {
    pub flavor: ApiFlavor,
    pub base_url: String,
    /// Name of the environment variable holding the key (the key itself is never stored).
    pub api_key_env: String,
    pub model: String,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Max tool-loop iterations per agent run.
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    /// Custom model-list endpoint for providers that don't follow the
    /// `{base}/models` convention.
    #[serde(default)]
    pub models_url: Option<String>,
}

/// A well-known API provider: endpoint, wire format and key variable.
#[derive(Debug, Clone, Copy)]
pub struct ApiPreset {
    pub name: &'static str,
    pub flavor: ApiFlavor,
    pub base_url: &'static str,
    pub key_env: &'static str,
    pub default_model: &'static str,
}

pub const API_PRESETS: &[ApiPreset] = &[
    ApiPreset { name: "DeepSeek", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://api.deepseek.com", key_env: "DEEPSEEK_API_KEY", default_model: "deepseek-chat" },
    ApiPreset { name: "Anthropic (Claude)", flavor: ApiFlavor::Anthropic, base_url: "https://api.anthropic.com", key_env: "ANTHROPIC_API_KEY", default_model: "claude-opus-5-5" },
    ApiPreset { name: "OpenAI", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://api.openai.com/v1", key_env: "OPENAI_API_KEY", default_model: "" },
    ApiPreset { name: "Google Gemini", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://generativelanguage.googleapis.com/v1beta/openai", key_env: "GEMINI_API_KEY", default_model: "" },
    ApiPreset { name: "xAI (Grok)", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://api.x.ai/v1", key_env: "XAI_API_KEY", default_model: "" },
    ApiPreset { name: "OpenRouter", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://openrouter.ai/api/v1", key_env: "OPENROUTER_API_KEY", default_model: "" },
    ApiPreset { name: "Moonshot (Kimi)", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://api.moonshot.cn/v1", key_env: "MOONSHOT_API_KEY", default_model: "" },
    ApiPreset { name: "阿里云百炼 (Qwen)", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1", key_env: "DASHSCOPE_API_KEY", default_model: "" },
    ApiPreset { name: "智谱 (GLM)", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://open.bigmodel.cn/api/paas/v4", key_env: "ZHIPUAI_API_KEY", default_model: "" },
    ApiPreset { name: "火山方舟 (豆包)", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://ark.cn-beijing.volces.com/api/v3", key_env: "ARK_API_KEY", default_model: "" },
    ApiPreset { name: "硅基流动 (SiliconFlow)", flavor: ApiFlavor::OpenAiCompatible, base_url: "https://api.siliconflow.cn/v1", key_env: "SILICONFLOW_API_KEY", default_model: "" },
    ApiPreset { name: "Ollama（本地）", flavor: ApiFlavor::OpenAiCompatible, base_url: "http://localhost:11434/v1", key_env: "", default_model: "" },
];

impl ApiPreset {
    pub fn config(&self) -> ApiConfig {
        ApiConfig {
            flavor: self.flavor,
            base_url: self.base_url.into(),
            api_key_env: self.key_env.into(),
            model: self.default_model.into(),
            max_tokens: if self.flavor == ApiFlavor::Anthropic { default_max_tokens() } else { 8000 },
            max_steps: default_max_steps(),
            models_url: None,
        }
    }

    /// The preset an existing configuration was made from, if any.
    pub fn matching(cfg: &ApiConfig) -> Option<&'static ApiPreset> {
        API_PRESETS
            .iter()
            .find(|p| p.base_url.trim_end_matches('/') == cfg.base_url.trim().trim_end_matches('/'))
    }
}

fn default_max_tokens() -> u32 {
    16000
}
fn default_max_steps() -> u32 {
    60
}

impl ApiConfig {
    pub fn deepseek() -> Self {
        Self {
            flavor: ApiFlavor::OpenAiCompatible,
            base_url: "https://api.deepseek.com".into(),
            api_key_env: "DEEPSEEK_API_KEY".into(),
            model: "deepseek-chat".into(),
            max_tokens: 8000,
            max_steps: default_max_steps(),
            models_url: None,
        }
    }

    pub fn anthropic() -> Self {
        Self {
            flavor: ApiFlavor::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            api_key_env: "ANTHROPIC_API_KEY".into(),
            model: "claude-opus-5-5".into(),
            max_tokens: default_max_tokens(),
            max_steps: default_max_steps(),
            models_url: None,
        }
    }
}

/// How much the CLI agent may do without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// File edits inside the workspace plus an allow-list of commands
    /// (python, latex, ls, ...). The default.
    #[default]
    AllowList,
    /// Skip all permission checks (the agent's own "dangerous" flag). Only for
    /// users who explicitly opt in.
    FullAuto,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentSpec {
    pub kind: AgentKind,
    /// Model override passed to the CLI (`--model`); ignored for `Api` (see `api.model`).
    #[serde(default)]
    pub model: Option<String>,
    /// Reasoning effort passed to CLIs that support it.
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permission: Permission,
    /// Extra raw CLI arguments.
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub api: Option<ApiConfig>,
}

impl AgentSpec {
    pub fn cli(kind: AgentKind) -> Self {
        Self {
            kind,
            model: None,
            effort: None,
            permission: Permission::AllowList,
            extra_args: vec![],
            api: if kind == AgentKind::Api {
                Some(ApiConfig::deepseek())
            } else {
                None
            },
        }
    }

    pub fn display(&self) -> String {
        match (&self.kind, &self.api, &self.model) {
            (AgentKind::Api, Some(api), _) => format!("API · {}", api.model),
            (_, _, Some(m)) if !m.is_empty() => format!("{} · {}", self.kind.label(), m),
            _ => self.kind.label().to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputLanguage {
    /// Same language as the manuscript.
    #[default]
    SameAsPaper,
    English,
    Chinese,
}

impl OutputLanguage {
    pub fn instruction(self) -> &'static str {
        match self {
            OutputLanguage::SameAsPaper => {
                "Write review.md / response.md in the same language as the manuscript."
            }
            OutputLanguage::English => "Write review.md / response.md in English.",
            OutputLanguage::Chinese => {
                "Write review.md / response.md in Simplified Chinese (keep technical terms, \
                 symbols and quotations from the paper in their original form). Any text you \
                 add to the manuscript itself must stay in the manuscript's language."
            }
        }
    }
}

/// Everything needed to start a debate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionConfig {
    pub title: String,
    /// Main manuscript file (.tex / .md / .txt). Its folder is copied as the paper project.
    pub draft: PathBuf,
    /// Optional folder (or single file) with the data behind the paper.
    #[serde(default)]
    pub data: Option<PathBuf>,
    /// Target journal / conference.
    #[serde(default)]
    pub venue: String,
    /// Research field, used to set the reviewer's expertise.
    #[serde(default)]
    pub field: String,
    /// Free-form notes for the reviewer (e.g. "focus on statistics").
    #[serde(default)]
    pub reviewer_brief: String,
    /// Free-form notes for the author (e.g. "do not drop experiment 3").
    #[serde(default)]
    pub author_brief: String,
    pub reviewer: AgentSpec,
    pub author: AgentSpec,
    /// Agent writing the final editor's summary. `None` = reuse the reviewer's agent.
    #[serde(default)]
    pub editor: Option<AgentSpec>,
    pub max_rounds: u32,
    #[serde(default)]
    pub language: OutputLanguage,
    /// Wait for the user between rounds.
    #[serde(default)]
    pub pause_each_round: bool,
    /// Let agents search the web (for missing references / novelty checks).
    #[serde(default)]
    pub allow_web: bool,
    /// Hard time limit per agent run, in minutes.
    #[serde(default = "default_timeout")]
    pub agent_timeout_min: u64,
    /// Go straight to the editor when the reviewer and author are deadlocked:
    /// the same major issues stay `unresolved` in two consecutive reviews.
    #[serde(default = "default_true")]
    pub stop_on_stalemate: bool,
    /// Once only minor issues remain, let the author revise one last time and
    /// then end with a final check (saves rounds of polishing).
    #[serde(default)]
    pub stop_when_minor_only: bool,
    /// Let agent CLIs keep these runs in their own session history.
    /// (agy and Copilot always do; pi and the API backend never do.)
    #[serde(default)]
    pub keep_agent_history: bool,
}

fn default_true() -> bool {
    true
}

fn default_timeout() -> u64 {
    60
}

impl SessionConfig {
    pub fn new(draft: PathBuf) -> Self {
        let title = guess_title(&draft).unwrap_or_else(|| {
            draft
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "paper".into())
        });
        Self {
            title,
            draft,
            data: None,
            venue: String::new(),
            field: String::new(),
            reviewer_brief: String::new(),
            author_brief: String::new(),
            reviewer: AgentSpec::cli(AgentKind::ClaudeCode),
            author: AgentSpec::cli(AgentKind::ClaudeCode),
            editor: None,
            max_rounds: 3,
            language: OutputLanguage::SameAsPaper,
            pause_each_round: false,
            allow_web: false,
            agent_timeout_min: default_timeout(),
            stop_on_stalemate: true,
            stop_when_minor_only: false,
            keep_agent_history: false,
        }
    }
}

/// Paper title from `\title{...}` (LaTeX) or the first `# ` heading (Markdown).
pub fn guess_title(draft: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(draft).ok()?;
    let title = if let Some(i) = text.find("\\title") {
        let rest = &text[i + 6..];
        // Skip an optional short title: \title[short]{long}.
        let rest = if rest.trim_start().starts_with('[') {
            &rest[rest.find(']')? + 1..]
        } else {
            rest
        };
        let start = rest.find('{')? + 1;
        let mut depth = 1;
        let mut end = start;
        for (j, c) in rest[start..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + j;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest[start..end].replace("\\\\", " ").replace(['\n', '~'], " ")
    } else {
        text.lines()
            .find(|l| l.starts_with("# "))?
            .trim_start_matches("# ")
            .to_string()
    };
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then(|| crate::util::clip(&title, 80))
}

/// The default database (sessions folder): `~/paper-rf/sessions`.
pub fn default_sessions_root() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("paper-rf")
        .join("sessions")
}

/// `$PAPER_RF_HOME`, which overrides the database location from the settings.
pub fn sessions_root_from_env() -> Option<PathBuf> {
    std::env::var_os("PAPER_RF_HOME").filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// The database: where sessions live. `$PAPER_RF_HOME`, else the location in
/// the settings, else `~/paper-rf/sessions`.
pub fn sessions_root() -> PathBuf {
    sessions_root_from_env()
        .or_else(|| settings().database)
        .unwrap_or_else(default_sessions_root)
}

/// Where Referee Forge keeps its own settings (not inside the database, which the
/// settings can move): `~/.config/paper-rf`.
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("paper-rf")
}

/// Application settings, saved as `config_dir()/settings.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AppSettings {
    /// Interface language code (zh, en, es, fr, ru).
    #[serde(default)]
    pub language: Option<String>,
    /// Database location; `None` = default.
    #[serde(default)]
    pub database: Option<PathBuf>,
}

impl AppSettings {
    fn path() -> PathBuf {
        config_dir().join("settings.json")
    }

    fn load() -> Self {
        let mut s: AppSettings = std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // Earlier versions kept the language next to the default database.
        if s.language.is_none() {
            let legacy = default_sessions_root().with_file_name("ui_lang");
            s.language = std::fs::read_to_string(legacy).ok().map(|l| l.trim().to_string());
        }
        s
    }
}

fn settings_cell() -> &'static std::sync::RwLock<AppSettings> {
    static CELL: std::sync::OnceLock<std::sync::RwLock<AppSettings>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| std::sync::RwLock::new(AppSettings::load()))
}

pub fn settings() -> AppSettings {
    settings_cell().read().unwrap().clone()
}

/// Change the settings and save them.
pub fn update_settings(f: impl FnOnce(&mut AppSettings)) -> anyhow::Result<()> {
    let snapshot = {
        let mut s = settings_cell().write().unwrap();
        f(&mut s);
        s.clone()
    };
    std::fs::create_dir_all(config_dir())?;
    std::fs::write(AppSettings::path(), serde_json::to_string_pretty(&snapshot)?)?;
    Ok(())
}
