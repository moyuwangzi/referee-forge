//! One side's agent settings: a "CLI Agent" tab (dropdown of known agent CLIs,
//! models and effort discovered from the CLI) and an "API" tab (provider
//! preset, endpoint, key variable, models fetched from the endpoint).

use crate::i18n::{t, tf, Placeholders};
use crate::widgets::field_row;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::searchable_list::SearchableListDelegate;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, Disableable, Icon, IndexPath, Selectable, Sizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::catalog::{self, AgentInfo, ModelChoice, AGENTS};
use rf_core::config::{AgentKind, AgentSpec, ApiConfig, ApiFlavor, ApiPreset, Permission, API_PRESETS};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const DEFAULT: &str = "";
const CUSTOM: &str = "\u{0}custom";

// ───────────────────────────── list items ─────────────────────────────

#[derive(Clone)]
struct AgentItem {
    info: &'static AgentInfo,
    installed: bool,
}

impl AgentItem {
    /// Why this agent can't be picked, if it can't.
    fn note(&self) -> Option<&'static str> {
        if !self.installed {
            Some(t("未安装"))
        } else if self.info.kind.is_none() {
            Some(t("已安装，但 Referee Forge 暂未适配"))
        } else {
            None
        }
    }
}

impl SelectItem for AgentItem {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.info.name.into()
    }

    fn value(&self) -> &Self::Value {
        &self.info.binary
    }

    fn disabled(&self) -> bool {
        self.note().is_some()
    }

}

/// The agent dropdown's rows: name, binary, and a right-aligned "!" with a
/// tooltip for agents that can't be picked.
struct AgentList(Vec<AgentItem>);

impl SearchableListDelegate for AgentList {
    type Item = AgentItem;

    fn items_count(&self, _: usize) -> usize {
        self.0.len()
    }

    fn item(&self, ix: IndexPath) -> Option<&Self::Item> {
        self.0.get(ix.row)
    }

    fn position<V>(&self, value: &V) -> Option<IndexPath>
    where
        Self::Item: SelectItem<Value = V>,
        V: PartialEq,
    {
        self.0
            .iter()
            .position(|i| i.value() == value)
            .map(|r| IndexPath::default().row(r))
    }

    fn render_item(
        &self,
        _ix: IndexPath,
        item: &Self::Item,
        checked: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let note = item.note();
        Some(
            h_flex()
                .w_full()
                .gap_2()
                .child(item.info.name)
                .child(div().text_xs().text_color(muted).child(item.info.binary))
                .child(div().flex_1())
                .when(checked, |d| d.child(Icon::new(Lucide::Check).small()))
                .when_some(note, |d, note| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("agent-note-{}", item.info.binary)))
                            .child(Icon::new(Lucide::CircleAlert).small().text_color(muted))
                            .tooltip(move |window, cx| Tooltip::new(note).build(window, cx)),
                    )
                })
                .into_any_element(),
        )
    }
}

#[derive(Clone)]
struct ModelItem {
    id: String,
    label: String,
    /// A saved model that the fetched list doesn't contain.
    current: bool,
}

impl SelectItem for ModelItem {
    type Value = String;

    fn title(&self) -> SharedString {
        match self.id.as_str() {
            DEFAULT if self.label == "默认" => t("默认").into(),
            DEFAULT => t("默认（由 agent 决定）").into(),
            CUSTOM => t("自定义…").into(),
            _ if self.current => tf("{}（当前）", &[&self.id]).into(),
            _ => self.label.clone().into(),
        }
    }

    fn value(&self) -> &Self::Value {
        &self.id
    }
}

#[derive(Clone)]
struct PresetItem {
    ix: usize,
    name: &'static str,
}

impl SelectItem for PresetItem {
    type Value = usize;

    fn title(&self) -> SharedString {
        t(self.name).into()
    }

    fn value(&self) -> &Self::Value {
        &self.ix
    }
}

fn model_items(models: &[ModelChoice], current: &str) -> Vec<ModelItem> {
    let mut items = vec![ModelItem { id: DEFAULT.into(), label: String::new(), current: false }];
    if !current.is_empty() && !models.iter().any(|m| m.id == current) {
        items.push(ModelItem { id: current.into(), label: current.into(), current: true });
    }
    items.extend(models.iter().map(|m| ModelItem { id: m.id.clone(), label: m.label.clone(), current: false }));
    items.push(ModelItem { id: CUSTOM.into(), label: String::new(), current: false });
    items
}

fn effort_items(kind: Option<AgentKind>) -> Vec<ModelItem> {
    let mut items = vec![ModelItem { id: DEFAULT.into(), label: "默认".into(), current: false }];
    if let Some(k) = kind {
        items.extend(catalog::efforts(k).iter().map(|e| ModelItem { id: e.to_string(), label: e.to_string(), current: false }));
    }
    items
}

/// Model lists per agent CLI, shared by both panels (listing can take seconds).
fn model_cache() -> &'static Mutex<HashMap<AgentKind, Result<Vec<ModelChoice>, String>>> {
    static CACHE: OnceLock<Mutex<HashMap<AgentKind, Result<Vec<ModelChoice>, String>>>> =
        OnceLock::new();
    CACHE.get_or_init(Default::default)
}

// ───────────────────────────── panel ─────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Cli,
    Api,
}

enum Loading {
    Idle,
    Busy,
    /// Number of models listed by the CLI.
    Listed(usize),
    /// Number of models fetched from the API.
    Fetched(usize),
    /// Listing failed; offer "default" / "custom" instead.
    ListFailed(String),
    Failed(String),
}

type ModelSelect = Entity<SelectState<SearchableVec<ModelItem>>>;

pub struct AgentPanel {
    id: &'static str,
    mode: Mode,
    // CLI tab
    agent: Entity<SelectState<AgentList>>,
    model: ModelSelect,
    custom_model: Entity<InputState>,
    effort: Entity<SelectState<Vec<ModelItem>>>,
    full_auto: bool,
    cli_status: Loading,
    // API tab
    preset: Entity<SelectState<Vec<PresetItem>>>,
    flavor: ApiFlavor,
    api_base: Entity<InputState>,
    api_key_env: Entity<InputState>,
    api_models_url: Entity<InputState>,
    api_model: ModelSelect,
    api_custom_model: Entity<InputState>,
    api_effort: Entity<SelectState<Vec<ModelItem>>>,
    api_status: Loading,
    _subs: Vec<Subscription>,
    placeholders: Placeholders,
}

impl AgentPanel {
    pub fn new(id: &'static str, spec: &AgentSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |ph: &str, v: String, window: &mut Window, cx: &mut Context<Self>| {
            let ph = ph.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v))
        };

        // ── CLI ──
        let agent_items: Vec<AgentItem> = AGENTS
            .iter()
            .map(|info| AgentItem { info, installed: info.installed() })
            .collect();
        let usable = |i: &AgentItem| !SelectItem::disabled(i);
        let cli_kind = if spec.kind == AgentKind::Api { AgentKind::ClaudeCode } else { spec.kind };
        let selected = agent_items
            .iter()
            .position(|i| i.info.kind == Some(cli_kind) && usable(i))
            .or_else(|| agent_items.iter().position(usable));
        let selected_kind = selected.and_then(|ix| agent_items[ix].info.kind);
        let agent = cx.new(|cx| {
            SelectState::new(AgentList(agent_items), selected.map(|r| IndexPath::default().row(r)), window, cx)
        });
        let cli_model = if spec.kind == AgentKind::Api { String::new() } else { spec.model.clone().unwrap_or_default() };
        let model = cx.new(|cx| {
            SelectState::new(SearchableVec::new(model_items(&[], &cli_model)), None, window, cx).searchable(true)
        });
        let effort = cx.new(|cx| SelectState::new(effort_items(selected_kind), None, window, cx));
        let custom_model = input("模型 id", String::new(), window, cx);

        // ── API ──
        let api = spec.api.clone().unwrap_or_else(ApiConfig::deepseek);
        let mut presets: Vec<PresetItem> = API_PRESETS
            .iter()
            .enumerate()
            .map(|(ix, p)| PresetItem { ix, name: p.name })
            .collect();
        presets.push(PresetItem { ix: API_PRESETS.len(), name: "自定义（OpenAI 兼容 / Anthropic）" });
        let preset_ix = ApiPreset::matching(&api)
            .and_then(|m| API_PRESETS.iter().position(|p| std::ptr::eq(p, m)))
            .unwrap_or(API_PRESETS.len());
        let preset = cx.new(|cx| {
            SelectState::new(presets, Some(IndexPath::default().row(preset_ix)), window, cx)
        });
        let api_model = cx.new(|cx| {
            SelectState::new(SearchableVec::new(model_items(&[], &api.model)), None, window, cx).searchable(true)
        });
        let api_effort = cx.new(|cx| SelectState::new(effort_items(Some(AgentKind::Api)), None, window, cx));

        let subs = vec![
            cx.subscribe_in(&agent, window, |this, _, ev: &SelectEvent<AgentList>, window, cx| {
                if let SelectEvent::Confirm(Some(_)) = ev {
                    this.on_agent_changed(window, cx);
                }
            }),
            cx.subscribe_in(&preset, window, |this, _, ev: &SelectEvent<Vec<PresetItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(ix)) = ev {
                    this.apply_preset(*ix, window, cx);
                }
            }),
            cx.subscribe_in(&model, window, |_, _, _: &SelectEvent<SearchableVec<ModelItem>>, _, cx| cx.notify()),
            cx.subscribe_in(&api_model, window, |_, _, _: &SelectEvent<SearchableVec<ModelItem>>, _, cx| cx.notify()),
        ];

        let mut this = Self {
            id,
            mode: if spec.kind == AgentKind::Api { Mode::Api } else { Mode::Cli },
            agent,
            model,
            custom_model,
            effort,
            full_auto: spec.permission == Permission::FullAuto,
            cli_status: Loading::Idle,
            preset,
            flavor: api.flavor,
            api_base: input("https://api.example.com/v1", api.base_url.clone(), window, cx),
            api_key_env: input("如 DEEPSEEK_API_KEY（本地服务可留空）", api.api_key_env.clone(), window, cx),
            api_models_url: input("（可选）模型列表接口，默认 {Base URL}/models", api.models_url.clone().unwrap_or_default(), window, cx),
            api_model,
            api_custom_model: input("模型 id", String::new(), window, cx),
            api_effort,
            api_status: Loading::Idle,
            _subs: subs,
            placeholders: Placeholders::default(),
        };
        this.placeholders.input(&this.custom_model, "模型 id");
        this.placeholders.input(&this.api_key_env, "如 DEEPSEEK_API_KEY（本地服务可留空）");
        this.placeholders.input(&this.api_models_url, "（可选）模型列表接口，默认 {Base URL}/models");
        this.placeholders.input(&this.api_custom_model, "模型 id");
        // Restore the saved model / effort selections.
        let effort_value = spec.effort.clone().unwrap_or_default();
        let (cli_effort, api_effort_v) = if spec.kind == AgentKind::Api {
            (String::new(), effort_value)
        } else {
            (effort_value, String::new())
        };
        this.model.update(cx, |s, cx| s.set_selected_value(&cli_model, window, cx));
        this.effort.update(cx, |s, cx| s.set_selected_value(&cli_effort, window, cx));
        this.api_model.update(cx, |s, cx| s.set_selected_value(&api.model, window, cx));
        this.api_effort.update(cx, |s, cx| s.set_selected_value(&api_effort_v, window, cx));
        if let Some(kind) = selected_kind {
            this.load_cli_models(kind, window, cx);
        }
        this
    }

    fn selected_kind(&self, cx: &App) -> Option<AgentKind> {
        let bin = *self.agent.read(cx).selected_value()?;
        AGENTS.iter().find(|a| a.binary == bin)?.kind
    }

    fn select_value(state: &ModelSelect, cx: &App) -> String {
        state.read(cx).selected_value().cloned().unwrap_or_default()
    }

    fn on_agent_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kind = self.selected_kind(cx);
        let effort = self.effort.read(cx).selected_value().cloned().unwrap_or_default();
        let items = effort_items(kind);
        let keep = items.iter().any(|i| i.id == effort);
        self.effort.update(cx, |s, cx| {
            s.set_items(items, window, cx);
            s.set_selected_value(&if keep { effort } else { String::new() }, window, cx);
        });
        self.model.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(model_items(&[], "")), window, cx);
            s.set_selected_value(&String::new(), window, cx);
        });
        if let Some(kind) = kind {
            self.load_cli_models(kind, window, cx);
        }
        cx.notify();
    }

    fn load_cli_models(&mut self, kind: AgentKind, window: &mut Window, cx: &mut Context<Self>) {
        let cached = model_cache().lock().unwrap().get(&kind).cloned();
        if let Some(result) = cached {
            self.set_cli_models(kind, result, window, cx);
            return;
        }
        self.cli_status = Loading::Busy;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { catalog::models(kind) })
                .await;
            model_cache().lock().unwrap().insert(kind, result.clone());
            let _ = this.update_in(cx, |this, window, cx| this.set_cli_models(kind, result, window, cx));
        })
        .detach();
    }

    fn set_cli_models(
        &mut self,
        kind: AgentKind,
        result: Result<Vec<ModelChoice>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_kind(cx) != Some(kind) {
            return; // The user switched agents meanwhile.
        }
        let current = Self::select_value(&self.model, cx);
        let current = if current == CUSTOM { String::new() } else { current };
        let models = match result {
            Ok(m) => {
                self.cli_status = Loading::Listed(m.len());
                m
            }
            Err(e) => {
                self.cli_status = Loading::ListFailed(e);
                vec![]
            }
        };
        self.model.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(model_items(&models, &current)), window, cx);
            s.set_selected_value(&current, window, cx);
        });
        cx.notify();
    }

    fn apply_preset(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = API_PRESETS.get(ix) else {
            return; // "Custom": keep whatever is typed.
        };
        self.flavor = p.flavor;
        for (e, v) in [
            (self.api_base.clone(), p.base_url),
            (self.api_key_env.clone(), p.key_env),
            (self.api_models_url.clone(), ""),
        ] {
            e.update(cx, |s, cx| s.set_value(v, window, cx));
        }
        let model = p.default_model.to_string();
        self.api_model.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(model_items(&[], &model)), window, cx);
            s.set_selected_value(&model, window, cx);
        });
        self.api_status = Loading::Idle;
        cx.notify();
    }

    fn api_config(&self, cx: &App) -> ApiConfig {
        let val = |e: &Entity<InputState>| e.read(cx).value().trim().to_string();
        let mut model = Self::select_value(&self.api_model, cx);
        if model == CUSTOM {
            model = val(&self.api_custom_model);
        }
        let models_url = val(&self.api_models_url);
        ApiConfig {
            flavor: self.flavor,
            base_url: val(&self.api_base),
            api_key_env: val(&self.api_key_env),
            model,
            max_tokens: if self.flavor == ApiFlavor::Anthropic { 16000 } else { 8000 },
            max_steps: 60,
            models_url: (!models_url.is_empty()).then_some(models_url),
        }
    }

    fn fetch_api_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.api_config(cx);
        if cfg.base_url.is_empty() {
            self.api_status = Loading::Failed(t("请先填写 Base URL").into());
            cx.notify();
            return;
        }
        self.api_status = Loading::Busy;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { rf_core::agent::list_api_models(&cfg).map_err(|e| format!("{e:#}")) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let current = Self::select_value(&this.api_model, cx);
                let current = if current == CUSTOM { String::new() } else { current };
                let models: Vec<ModelChoice> = match result {
                    Ok(list) => {
                        this.api_status = Loading::Fetched(list.len());
                        list.into_iter()
                            .map(|(id, label)| ModelChoice { id, label })
                            .collect()
                    }
                    Err(e) => {
                        this.api_status = Loading::Failed(e);
                        vec![]
                    }
                };
                // With no model chosen yet, preselect the first one fetched.
                let pick = if current.is_empty() {
                    models.first().map(|m| m.id.clone()).unwrap_or_default()
                } else {
                    current.clone()
                };
                let mut items = model_items(&models, &current);
                items.remove(0); // An API call needs an explicit model.
                this.api_model.update(cx, |s, cx| {
                    s.set_items(SearchableVec::new(items), window, cx);
                    s.set_selected_value(&pick, window, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn to_spec(&self, cx: &App) -> Result<AgentSpec, String> {
        let opt = |s: String| (!s.is_empty()).then_some(s);
        match self.mode {
            Mode::Cli => {
                let kind = self
                    .selected_kind(cx)
                    .ok_or(t("请选择一个已安装的 agent"))?;
                let mut model = Self::select_value(&self.model, cx);
                if model == CUSTOM {
                    model = self.custom_model.read(cx).value().trim().to_string();
                }
                Ok(AgentSpec {
                    kind,
                    model: opt(model),
                    effort: opt(self.effort.read(cx).selected_value().cloned().unwrap_or_default()),
                    permission: if self.full_auto { Permission::FullAuto } else { Permission::AllowList },
                    extra_args: vec![],
                    api: None,
                })
            }
            Mode::Api => {
                let api = self.api_config(cx);
                if api.model.is_empty() {
                    return Err(t("API 还没有选择模型：点「获取模型」或选择「自定义…」").into());
                }
                Ok(AgentSpec {
                    kind: AgentKind::Api,
                    model: None,
                    effort: opt(self.api_effort.read(cx).selected_value().cloned().unwrap_or_default()),
                    permission: Permission::AllowList,
                    extra_args: vec![],
                    api: Some(api),
                })
            }
        }
    }

    fn status_line(&self, status: &Loading, cx: &App) -> Option<Div> {
        let (text, color) = match status {
            Loading::Idle => return None,
            Loading::Busy => (t("正在获取模型列表…").to_string(), cx.theme().muted_foreground),
            Loading::Listed(n) => (tf("{} 个模型可选", &[n]), cx.theme().muted_foreground),
            Loading::Fetched(n) => (tf("获取到 {} 个模型", &[n]), cx.theme().muted_foreground),
            Loading::ListFailed(e) => (tf("{}；可选「默认」或「自定义」", &[&crate::i18n::core(e)]), cx.theme().red),
            Loading::Failed(e) => (crate::i18n::core(e), cx.theme().red),
        };
        Some(div().text_xs().text_color(color).child(text))
    }

    fn render_cli(&self, cx: &mut Context<Self>) -> Div {
        let id = self.id;
        let custom = Self::select_value(&self.model, cx) == CUSTOM;
        let kind = self.selected_kind(cx);
        let sandbox_note = match kind {
            Some(AgentKind::Pi | AgentKind::OpenCode) if cfg!(target_os = "linux") => t("（未勾选时在 bwrap 沙箱中运行：只能写会话目录）"),
            _ => t("（跳过该 CLI 的所有权限确认，仅在可信环境中使用）"),
        };
        v_flex()
            .gap_2()
            .child(field_row(
                "Agent",
                Select::new(&self.agent).small().placeholder(t("选择 agent")).menu_max_h(px(420.)),
                cx,
            ))
            .child(field_row(
                t("模型"),
                v_flex()
                    .gap_1()
                    .child(
                        Select::new(&self.model)
                            .small()
                            .placeholder(t("默认"))
                            .search_placeholder(t("搜索模型"))
                            .menu_max_h(px(360.)),
                    )
                    .when(custom, |d| d.child(Input::new(&self.custom_model).small()))
                    .when_some(self.status_line(&self.cli_status, cx), |d, s| d.child(s)),
                cx,
            ))
            .child(field_row("Effort", Select::new(&self.effort).small(), cx))
            .child(field_row(
                t("权限"),
                Checkbox::new(SharedString::from(format!("{id}-fullauto")))
                    .label(format!("{}{sandbox_note}", t("完全自动")))
                    .checked(self.full_auto)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.full_auto = *checked;
                        cx.notify();
                    })),
                cx,
            ))
    }

    fn render_api(&self, cx: &mut Context<Self>) -> Div {
        let id = self.id;
        let custom = Self::select_value(&self.api_model, cx) == CUSTOM;
        let busy = matches!(self.api_status, Loading::Busy);
        let flavors = [
            (ApiFlavor::OpenAiCompatible, t("OpenAI 兼容")),
            (ApiFlavor::Anthropic, "Anthropic"),
        ]
        .into_iter()
        .map(|(f, label)| {
            Button::new(SharedString::from(format!("{id}-flavor-{f:?}")))
                .xsmall()
                .label(label)
                .selected(self.flavor == f)
                .when(self.flavor == f, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.flavor = f;
                    cx.notify();
                }))
        })
        .collect::<Vec<_>>();
        v_flex()
            .gap_2()
            .child(field_row(t("服务商"), Select::new(&self.preset).small().menu_max_h(px(420.)), cx))
            .child(field_row(t("接口格式"), h_flex().gap_1().children(flavors), cx))
            .child(field_row("Base URL", Input::new(&self.api_base).small(), cx))
            .child(field_row(t("Key 环境变量"), Input::new(&self.api_key_env).small(), cx))
            .child(field_row(t("模型列表接口"), Input::new(&self.api_models_url).small(), cx))
            .child(field_row(
                t("模型"),
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Select::new(&self.api_model)
                                        .small()
                                        .placeholder(t("先点「获取模型」"))
                                        .search_placeholder(t("搜索模型"))
                                        .menu_max_h(px(360.)),
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("{id}-fetch")))
                                    .small()
                                    .icon(Icon::new(Lucide::RefreshCw))
                                    .label(if busy { t("获取中…") } else { t("获取模型") })
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| this.fetch_api_models(window, cx))),
                            ),
                    )
                    .when(custom, |d| d.child(Input::new(&self.api_custom_model).small()))
                    .when_some(self.status_line(&self.api_status, cx), |d, s| d.child(s)),
                cx,
            ))
            .child(field_row("Effort", Select::new(&self.api_effort).small(), cx))
    }
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.placeholders.refresh(window, cx);
        let id = self.id;
        let tabs = [(Mode::Cli, "CLI Agent"), (Mode::Api, "API")]
            .into_iter()
            .map(|(m, label)| {
                Button::new(SharedString::from(format!("{id}-mode-{label}")))
                    .small()
                    .label(label)
                    .selected(self.mode == m)
                    .when(self.mode == m, |b| b.primary())
                    .when(self.mode != m, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mode = m;
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let body = match self.mode {
            Mode::Cli => self.render_cli(cx),
            Mode::Api => self.render_api(cx),
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_1()
                    .p(px(3.))
                    .rounded_md()
                    .bg(cx.theme().muted)
                    .w_full()
                    .children(tabs.into_iter().map(|b| div().flex_1().child(b.w_full()))),
            )
            .child(body)
    }
}
