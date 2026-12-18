//! Typed construction configuration for feature bundles, which own every installed
//! tool and lifecycle hook.
//!
//! Configuration values select and parameterize an installation. The corresponding
//! identity enums describe installed components and do not carry construction data.
//! Unit configurations serialize as variant names; parameterized configurations use
//! externally tagged objects, such as `{"ExtraSystemPrompt":{"prompt":"Be concise."}}`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Default number of result-correction retries for the TypedResult bundle.
pub const DEFAULT_RESULT_RETRIES: u32 = 3;

/// Default number of reviewer rejections before a Review goal is blocked.
pub const DEFAULT_REVIEW_REJECTIONS: u32 = 3;

fn enabled() -> bool {
    true
}

/// One entry of a `DecisionModels` bundle's allowed models, resolved each time
/// the agent calls a decision model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub enum DecisionModelSelection {
    /// This decision model, written as its slug, such as `openrouter/vendor/model`.
    Fixed(llm_api::providers::Model),
    /// The session's decision model, when the session has one.
    Global,
    /// Every pinned decision model in the catalog, in catalog order.
    Pinned,
}

/// Construction configuration for a feature bundle that owns related components.
///
/// Bundles install their tools and hooks in list order, and hooks run in that
/// order. `Startup` must be listed first: its creation hooks start a new
/// context, clearing anything earlier creation hooks wrote. Bundle ownership keeps
/// shared state and cleanup together instead of independently constructing each
/// component from its identity.
///
/// `Bash` keeps its unit form: a bare `"Bash"` reads as `Bash { functions:
/// false }`, and that value is written back as `"Bash"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(remote = "Self", deny_unknown_fields)]
#[schemars(transform = accept_bare_bash)]
pub enum BundleConfig {
    /// Initializes a new root agent's context: model, base instructions, and tool
    /// definitions, plus the selected optional context. Also follows session model
    /// updates unless the definition pins its own model.
    Startup {
        /// Add the base assistant instructions to the new context. When false,
        /// startup only begins the context and sets its model. Defaults to true.
        #[serde(default = "enabled")]
        base_prompt: bool,
        /// Load project instructions from the working directory hierarchy.
        /// Defaults to true.
        #[serde(default = "enabled")]
        project_context: bool,
        /// Add the session working directory to context. Defaults to true.
        #[serde(default = "enabled")]
        cwd: bool,
        /// Load the definition's skill catalogue. Defaults to true.
        #[serde(default = "enabled")]
        skills: bool,
    },
    /// Stops after a response without tool calls. This is the ordinary completion
    /// policy, incompatible with Goal, TypedResult, and Review.
    StopWithoutTools,
    /// Appends a configured system message when a root agent is created, after
    /// startup. Forks inherit it with the rest of their context.
    ExtraSystemPrompt {
        /// System prompt text owned by this bundle installation.
        prompt: String,
    },
    /// Installs file tools, optionally restricted to reading.
    FileTools {
        /// When true, install only the reading tools; when false, also install
        /// Edit and Write. Defaults to false when omitted from the payload.
        #[serde(default)]
        read_only: bool,
        /// When true, also install the Ls, Grep, and Find search tools.
        /// Defaults to false when omitted from the payload, and is omitted when false.
        #[serde(default, skip_serializing_if = "is_false")]
        search: bool,
    },
    /// Installs Bash, InteractBash, and CloseBash with shared process sessions.
    /// Written as a bare `"Bash"` when `functions` is false.
    Bash {
        /// Put the agent's bash functions, the commands other bundles install
        /// such as `board-messages` or `decide`, on each Bash session's PATH,
        /// with `psa-help` and a system prompt listing them. Defaults to false.
        #[serde(default, skip_serializing_if = "is_false")]
        functions: bool,
    },
    /// Installs the CodeMode execution and reset tools.
    CodeMode,
    /// Installs goal tools and their goal-aware stopping policy.
    Goal {
        /// When true, install only StopWithoutTools for noninteractive agents;
        /// when false, install goal tools and policy for every agent. Defaults to true.
        #[serde(default = "default_interactive_only")]
        interactive_only: bool,
    },
    /// Installs the tool for requesting structured client input.
    AskQuestion {
        /// When true, skip this bundle for noninteractive agents; when false,
        /// install its question tool for every agent. Defaults to true.
        #[serde(default = "default_interactive_only")]
        interactive_only: bool,
    },
    /// Installs tools for creating, listing, and waiting on agents in the session.
    Subagents,
    /// Installs the tool for sending a private message to another agent in the session.
    DirectMessages,
    /// Installs the session message board: posting, with delivery to mentioned
    /// agents, and CodeMode functions for reading posts.
    MessageBoard,
    /// Installs schema-validated result recording and its completion policy.
    TypedResult {
        /// Object-root JSON Schema required for recorded result values.
        /// Schema and completion-mode compatibility are validated by the server.
        schema: llm_api::api::ToolSchema,
        /// Maximum result-correction retries; defaults to three when omitted.
        #[serde(default = "default_result_retries")]
        max_retries: u32,
    },
    /// Goal mode in which a hidden reviewer agent, not the agent, decides when
    /// the goal is complete. Goals are set with the `/goal` command; the agent
    /// gets no goal tools. While a goal runs, each reply without tool calls goes
    /// with the goal to a reviewer with read-only file tools in the same working
    /// directory. Approval completes the goal and settles the run with that reply
    /// as its text Result; rejection returns the reviewer's feedback to the agent,
    /// which keeps working. Without a running goal, replies settle as with
    /// StopWithoutTools. Incompatible with StopWithoutTools, Goal, and TypedResult.
    Review {
        /// Reviewer model and effort. `Parent` uses the reviewed agent's model
        /// policy. Defaults to `Global`, the session's model.
        #[serde(default = "default_review_model")]
        model: crate::api::ModelSelection,
        /// Extra reviewer instructions, such as acceptance criteria, appended to
        /// its built-in reviewer system prompt. Defaults to none.
        #[serde(default)]
        prompt: Option<String>,
        /// Rejections allowed for one goal; the next blocks the goal with the
        /// reviewer's feedback as its reason, until it is resumed. Defaults to three.
        #[serde(default = "default_review_rejections")]
        max_rejections: u32,
    },
    /// Installs `list_sessions` and `export_trace` as CodeMode functions, and as
    /// the bash commands `list-sessions` and `export-trace` when Bash functions
    /// are enabled.
    Traces,
    /// Installs web search and page extraction tools backed by a search service.
    /// The service's API key is a server secret, never part of this configuration.
    WebSearch {
        /// Search service to use. Defaults to Tavily.
        #[serde(default)]
        backend: WebSearchBackend,
    },
    /// Installs the CodeMode functions for calling decision models, restricted to
    /// the models selected here.
    DecisionModels {
        /// Allowed decision models in order, resolved at each call; repeated
        /// models keep their first position. Defaults to empty.
        #[serde(default)]
        models: Vec<DecisionModelSelection>,
        /// Use the first allowed model when a call names none; otherwise calls
        /// must name a model. Defaults to true.
        #[serde(default = "enabled")]
        first_model_default: bool,
    },
    /// Summarizes older context before inference once it nears the context window,
    /// and handles the manual `Compact` command, using a hidden summarizer agent.
    Compaction {
        /// Space reserved for the next response; defaults to 16384 tokens.
        #[serde(default = "default_compaction_reserve_tokens")]
        reserve_tokens: u64,
        /// Recent conversation budget to retain verbatim; defaults to 20000 tokens.
        #[serde(default = "default_compaction_keep_recent_tokens")]
        keep_recent_tokens: u64,
        /// Override the model catalog's context window, including for unknown models.
        #[serde(default)]
        context_window: Option<u64>,
    },
    /// Handles the `Reprompt` command, which sets a schedule for periodically
    /// messaging the agent while it is idle, for always-on agents. Schedules
    /// persist in the agent's trace and resume when the server restarts.
    Reprompt,
}

impl BundleConfig {
    /// Return the bundle's identity independently of its construction data.
    pub fn id(&self) -> BundleId {
        match self {
            Self::Startup { .. } => BundleId::Startup,
            Self::StopWithoutTools => BundleId::StopWithoutTools,
            Self::ExtraSystemPrompt { .. } => BundleId::ExtraSystemPrompt,
            Self::FileTools { .. } => BundleId::FileTools,
            Self::Bash { .. } => BundleId::Bash,
            Self::CodeMode => BundleId::CodeMode,
            Self::Goal { .. } => BundleId::Goal,
            Self::AskQuestion { .. } => BundleId::AskQuestion,
            Self::Subagents => BundleId::Subagents,
            Self::DirectMessages => BundleId::DirectMessages,
            Self::MessageBoard => BundleId::MessageBoard,
            Self::TypedResult { .. } => BundleId::TypedResult,
            Self::Review { .. } => BundleId::Review,
            Self::Compaction { .. } => BundleId::Compaction,
            Self::Traces => BundleId::Traces,
            Self::WebSearch { .. } => BundleId::WebSearch,
            Self::DecisionModels { .. } => BundleId::DecisionModels,
            Self::Reprompt => BundleId::Reprompt,
        }
    }

    /// Generate a typed-result configuration with the default correction retry budget.
    /// Uses the schema for values accepted by Serde. The server validates the schema
    /// and requires an object root; this constructor only generates configuration.
    pub fn typed_result<T: JsonSchema>() -> Self {
        Self::typed_result_with_retries::<T>(DEFAULT_RESULT_RETRIES)
    }

    /// Generate a typed-result configuration with an explicit correction retry budget.
    /// A zero budget disables correction retries. This does not validate the schema
    /// or compatibility with other completion policies.
    pub fn typed_result_with_retries<T: JsonSchema>(max_retries: u32) -> Self {
        Self::TypedResult {
            schema: llm_api::api::ToolSchema::for_type::<T>(),
            max_retries,
        }
    }
}

/// Index of `Bash` among the variants, for writing its unit form.
const BASH_VARIANT_INDEX: u32 = 4;
const BASH: &str = "Bash";

impl Serialize for BundleConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Bash { functions: false } => {
                serializer.serialize_unit_variant("BundleConfig", BASH_VARIANT_INDEX, BASH)
            }
            config => BundleConfig::serialize(config, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BundleConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(BundleConfigVisitor)
    }
}

/// Reads a bare `"Bash"` as the unit form and hands everything else to the
/// derived deserializer, so its errors and source positions are kept.
struct BundleConfigVisitor;

impl<'de> serde::de::Visitor<'de> for BundleConfigVisitor {
    type Value = BundleConfig;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a bundle name or a single-key bundle table")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<BundleConfig, E> {
        if value == BASH {
            return Ok(BundleConfig::Bash { functions: false });
        }
        BundleConfig::deserialize(serde::de::value::StrDeserializer::<E>::new(value))
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<BundleConfig, A::Error> {
        BundleConfig::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }

    fn visit_enum<A: serde::de::EnumAccess<'de>>(self, data: A) -> Result<BundleConfig, A::Error> {
        BundleConfig::deserialize(serde::de::value::EnumAccessDeserializer::new(data))
    }
}

/// Adds the bare `"Bash"` form to the derived schema's alternatives.
fn accept_bare_bash(schema: &mut schemars::Schema) {
    if let Some(serde_json::Value::Array(variants)) = schema.get_mut("oneOf") {
        variants.push(serde_json::json!({
            "type": "string",
            "const": BASH,
            "description": "Bash with functions set to false.",
        }));
    }
}

fn default_compaction_reserve_tokens() -> u64 {
    16384
}

fn default_compaction_keep_recent_tokens() -> u64 {
    20000
}

fn default_result_retries() -> u32 {
    DEFAULT_RESULT_RETRIES
}

fn default_review_model() -> crate::api::ModelSelection {
    crate::api::ModelSelection::Global
}

fn default_review_rejections() -> u32 {
    DEFAULT_REVIEW_REJECTIONS
}

/// Search service behind the WebSearch bundle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum WebSearchBackend {
    /// Tavily (<https://tavily.com>), using the `tavily_api_key` secret.
    #[default]
    Tavily,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn default_interactive_only() -> bool {
    true
}

/// Identity of a built-in feature bundle, without its construction data.
/// Use [`BundleConfig`] when selecting a bundle installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BundleId {
    /// Initializes a new agent's context and follows session model updates.
    Startup,
    /// Installs the ordinary stop-after-a-response-without-tools completion policy.
    StopWithoutTools,
    /// Appends a configured system message on creation.
    ExtraSystemPrompt,
    /// Installs Read, optionally Ls, Grep, and Find, and, unless read-only, Edit and Write.
    FileTools,
    /// Installs the Bash, InteractBash, and CloseBash tools with shared sessions.
    Bash,
    /// Installs the CodeMode execution and reset tools.
    CodeMode,
    /// Installs goal tools and a goal-aware stopping policy.
    Goal,
    /// Installs the tool for requesting structured client input.
    AskQuestion,
    /// Installs tools for creating, listing, and waiting on agents in the session.
    Subagents,
    /// Installs the tool for sending a private message to another agent.
    DirectMessages,
    /// Installs the session message board tools.
    MessageBoard,
    /// Installs schema-validated result recording and its completion policy.
    TypedResult,
    /// Installs the completion policy in which a reviewer agent approves completion.
    Review,
    /// Installs automatic context compaction and the `Compact` command.
    Compaction,
    /// Installs session listing and trace export tools.
    Traces,
    /// Installs web search and page extraction tools.
    WebSearch,
    /// Installs the CodeMode functions for calling decision models.
    DecisionModels,
    /// Installs the `Reprompt` command and its idle-agent schedule.
    Reprompt,
}

/// Identity of a tool or function, independent of construction data and the
/// same on every surface it is offered on: a tool, a CodeMode function, or a
/// bash command. Tools and functions are installed through their owning
/// [`BundleConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolId {
    /// Reads file contents.
    Read,
    /// Edits a file using exact text replacements.
    Edit,
    /// Writes file contents.
    Write,
    /// Starts a shell command.
    Bash,
    /// Sends input to or polls a running shell command.
    InteractBash,
    /// Stops a running shell command.
    CloseBash,
    /// Executes code through the CodeMode tool.
    CodeMode,
    /// Resets the CodeMode REPL without deleting prior checkpoints or tool results.
    ResetCodeMode,
    /// Sets the agent's goal when goal mode is installed.
    SetGoal,
    /// Updates the status of the agent's goal.
    SetGoalStatus,
    /// Requests structured input from a connected client.
    AskQuestion,
    /// Creates a subagent from a permitted definition.
    CreateAgent,
    /// Sends an attributed message to another agent.
    SendMessage,
    /// Waits for an agent message.
    WaitMessage,
    /// Lists agents visible to the subagent tools.
    ListAgents,
    /// Records a structured result validated against the installed result schema.
    RecordResult,
    /// Exports a session as a harness-neutral trace directory on the probe.
    ExportTrace,
    /// Lists psa sessions.
    ListSessions,
    /// Searches the web.
    WebSearch,
    /// Extracts the readable content of web pages.
    WebExtract,
    /// Posts a message to the session's board, delivering it to mentioned agents.
    PostMessage,
    /// Lists a directory's entries.
    Ls,
    /// Searches file contents with ripgrep.
    Grep,
    /// Finds files by glob pattern with fd.
    Find,
    /// Reads the session's message board.
    BoardMessages,
    /// Reads the board posts that are new since the last read.
    NewBoardMessages,
    /// Asks a decision model a structured question.
    Decide,
    /// Lists the decision models an agent may ask.
    ListDecisionModels,
    /// Shows a CodeMode function's stub.
    CodeModeHelp,
    /// Reads earlier tool results from CodeMode.
    PriorResults,
    /// Lists the agent's bash commands.
    PsaHelp,
}

impl ToolId {
    /// Every ID, in declaration order.
    pub const ALL: [ToolId; 31] = [
        ToolId::Read,
        ToolId::Edit,
        ToolId::Write,
        ToolId::Bash,
        ToolId::InteractBash,
        ToolId::CloseBash,
        ToolId::CodeMode,
        ToolId::ResetCodeMode,
        ToolId::SetGoal,
        ToolId::SetGoalStatus,
        ToolId::AskQuestion,
        ToolId::CreateAgent,
        ToolId::SendMessage,
        ToolId::WaitMessage,
        ToolId::ListAgents,
        ToolId::RecordResult,
        ToolId::ExportTrace,
        ToolId::ListSessions,
        ToolId::WebSearch,
        ToolId::WebExtract,
        ToolId::PostMessage,
        ToolId::Ls,
        ToolId::Grep,
        ToolId::Find,
        ToolId::BoardMessages,
        ToolId::NewBoardMessages,
        ToolId::Decide,
        ToolId::ListDecisionModels,
        ToolId::CodeModeHelp,
        ToolId::PriorResults,
        ToolId::PsaHelp,
    ];

    /// A stable snake_case name, as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            ToolId::Read => "read",
            ToolId::Edit => "edit",
            ToolId::Write => "write",
            ToolId::Bash => "bash",
            ToolId::InteractBash => "interact_bash",
            ToolId::CloseBash => "close_bash",
            ToolId::CodeMode => "codemode",
            ToolId::ResetCodeMode => "reset_codemode",
            ToolId::SetGoal => "set_goal",
            ToolId::SetGoalStatus => "set_goal_status",
            ToolId::AskQuestion => "ask_question",
            ToolId::CreateAgent => "create_agent",
            ToolId::SendMessage => "send_message",
            ToolId::WaitMessage => "wait_message",
            ToolId::ListAgents => "list_agents",
            ToolId::RecordResult => "record_result",
            ToolId::ExportTrace => "export_trace",
            ToolId::ListSessions => "list_sessions",
            ToolId::WebSearch => "web_search",
            ToolId::WebExtract => "web_extract",
            ToolId::PostMessage => "post_message",
            ToolId::Ls => "ls",
            ToolId::Grep => "grep",
            ToolId::Find => "find",
            ToolId::BoardMessages => "board_messages",
            ToolId::NewBoardMessages => "new_board_messages",
            ToolId::Decide => "decide",
            ToolId::ListDecisionModels => "list_decision_models",
            ToolId::CodeModeHelp => "codemode_help",
            ToolId::PriorResults => "prior_results",
            ToolId::PsaHelp => "psa_help",
        }
    }

    /// The ID [`Self::as_str`] names.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|id| id.as_str() == name)
    }
}

/// When an installed hook runs in an agent's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HookStage {
    /// Once, when a new agent is created.
    AgentCreate,
    /// After each session metadata update, including for idle agents.
    SessionUpdate,
    /// Before each inference request.
    BeforeRequest,
    /// After each inference request.
    AfterRequest,
    /// When a submitted agent command, such as `Compact`, is dispatched.
    Command,
}

/// A model-facing tool as installed for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledTool {
    /// Native tool implementation identifier.
    pub id: ToolId,
    /// Model-facing tool name.
    pub name: String,
    /// Model-facing description.
    pub description: String,
}

/// A lifecycle or command hook as installed for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledHook {
    /// When the hook runs.
    pub stage: HookStage,
    /// Implementation name, such as `ProjectContext`.
    pub name: String,
}

/// A function callable from CodeMode as installed for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledCodeModeFunction {
    /// Python-facing function name.
    pub name: String,
    /// Function description.
    pub description: String,
    /// Listed only by `help`, not in the system prompt.
    pub help_only: bool,
}

/// A command callable from the agent's bash sessions as installed for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledBashFunction {
    /// Command name.
    pub name: String,
    /// One-line summary.
    pub summary: String,
}

/// The components one bundle installed for an agent, in installation order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledBundle {
    /// Construction configuration from the agent's definition.
    pub config: BundleConfig,
    pub tools: Vec<InstalledTool>,
    pub hooks: Vec<InstalledHook>,
    pub codemode_functions: Vec<InstalledCodeModeFunction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bash_functions: Vec<InstalledBashFunction>,
}

/// Every component installed for an agent, grouped by the bundle that owns it.
/// Bundles may install nothing for some agents, such as interactive-only bundles
/// on noninteractive agents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentComponents {
    /// Bundles in definition order.
    pub bundles: Vec<InstalledBundle>,
}

/// A configuration cannot safely establish its selected completion policy.
#[derive(Debug, thiserror::Error)]
pub enum CompletionConfigurationError {
    /// More than one distinct completion policy was selected, including defaults.
    #[error(
        "StopWithoutTools, Goal, TypedResult, and Review completion modes are mutually exclusive"
    )]
    IncompatibleModes,
}

/// Validate completion-policy selection after applying server defaults.
///
/// StopWithoutTools, Goal, TypedResult, and Review are mutually incompatible, even when a
/// bundle's installation policy could skip a particular agent. Duplicate bundles
/// are rejected at installation, not here. The server
/// additionally compiles TypedResult schemas when saving configs.
pub fn validate_completion_modes(
    bundles: &[BundleConfig],
) -> Result<(), CompletionConfigurationError> {
    let selects = |mode: BundleId| bundles.iter().any(|bundle| bundle.id() == mode);
    let modes = [
        BundleId::StopWithoutTools,
        BundleId::Goal,
        BundleId::TypedResult,
        BundleId::Review,
    ]
    .into_iter()
    .filter(|mode| selects(*mode))
    .count();
    if modes > 1 {
        return Err(CompletionConfigurationError::IncompatibleModes);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ToolId;
    use llm_api::providers::Model;
    use serde_json::json;

    #[test]
    fn component_configurations_preserve_identity_and_roundtrip() {
        for (config, id) in [
            (
                BundleConfig::Startup {
                    base_prompt: true,
                    project_context: false,
                    cwd: true,
                    skills: false,
                },
                BundleId::Startup,
            ),
            (BundleConfig::StopWithoutTools, BundleId::StopWithoutTools),
            (
                BundleConfig::ExtraSystemPrompt {
                    prompt: "Follow these instructions. 🦀".into(),
                },
                BundleId::ExtraSystemPrompt,
            ),
            (
                BundleConfig::FileTools {
                    read_only: false,
                    search: false,
                },
                BundleId::FileTools,
            ),
            (BundleConfig::Bash { functions: false }, BundleId::Bash),
            (BundleConfig::CodeMode, BundleId::CodeMode),
            (
                BundleConfig::Goal {
                    interactive_only: true,
                },
                BundleId::Goal,
            ),
            (
                BundleConfig::AskQuestion {
                    interactive_only: true,
                },
                BundleId::AskQuestion,
            ),
            (BundleConfig::Subagents, BundleId::Subagents),
            (BundleConfig::DirectMessages, BundleId::DirectMessages),
            (BundleConfig::MessageBoard, BundleId::MessageBoard),
            (BundleConfig::Traces, BundleId::Traces),
            (BundleConfig::Reprompt, BundleId::Reprompt),
            (
                BundleConfig::WebSearch {
                    backend: WebSearchBackend::Tavily,
                },
                BundleId::WebSearch,
            ),
            (
                BundleConfig::DecisionModels {
                    models: vec![
                        DecisionModelSelection::Global,
                        DecisionModelSelection::Fixed(
                            Model::parse_slug("openrouter/vendor/decider").unwrap(),
                        ),
                        DecisionModelSelection::Pinned,
                    ],
                    first_model_default: false,
                },
                BundleId::DecisionModels,
            ),
            (
                BundleConfig::TypedResult {
                    schema: serde_json::json!({"type": "object"}).into(),
                    max_retries: DEFAULT_RESULT_RETRIES,
                },
                BundleId::TypedResult,
            ),
        ] {
            assert_eq!(config.id(), id);
            let wire = serde_json::to_value(&config).unwrap();
            assert_eq!(
                serde_json::from_value::<BundleConfig>(wire).unwrap(),
                config
            );
        }
    }

    #[test]
    fn decision_models_bundle_defaults_to_nothing_allowed() {
        let config: BundleConfig = serde_json::from_value(json!({"DecisionModels": {}})).unwrap();
        assert_eq!(
            config,
            BundleConfig::DecisionModels {
                models: Vec::new(),
                first_model_default: true,
            }
        );

        let config: BundleConfig = serde_json::from_value(json!({"DecisionModels": {
            "models": [{"Fixed": "openrouter/vendor/a"}, "Global", "Pinned"],
        }}))
        .unwrap();
        let BundleConfig::DecisionModels { models, .. } = config else {
            panic!("not a DecisionModels bundle");
        };
        assert_eq!(
            models[0],
            DecisionModelSelection::Fixed(Model::parse_slug("openrouter/vendor/a").unwrap())
        );
        assert_eq!(
            models[1..],
            [
                DecisionModelSelection::Global,
                DecisionModelSelection::Pinned
            ]
        );
    }

    #[test]
    fn compaction_payload_defaults_and_rejects_invalid_settings() {
        let config: BundleConfig =
            serde_json::from_value(serde_json::json!({"Compaction": {}})).unwrap();
        assert_eq!(
            config,
            BundleConfig::Compaction {
                reserve_tokens: 16384,
                keep_recent_tokens: 20000,
                context_window: None,
            }
        );
        assert_eq!(config.id(), BundleId::Compaction);
        let wire = serde_json::to_value(&config).unwrap();
        assert_eq!(
            serde_json::from_value::<BundleConfig>(wire).unwrap(),
            config
        );
        for invalid in [
            serde_json::json!("Compaction"),
            serde_json::json!({"Compaction": {"reserve_tokens": -1}}),
            serde_json::json!({"Compaction": {"keep_recent_tokens": 1.5}}),
            serde_json::json!({"Compaction": {"context_window": "large"}}),
            serde_json::json!({"Compaction": {"unknown": true}}),
        ] {
            assert!(serde_json::from_value::<BundleConfig>(invalid).is_err());
        }
    }

    #[test]
    fn file_tools_payload_defaults_to_writable_and_roundtrips_both_flags() {
        let config: BundleConfig = serde_json::from_value(json!({"FileTools": {}})).unwrap();
        assert_eq!(
            config,
            BundleConfig::FileTools {
                read_only: false,
                search: false
            }
        );
        assert_eq!(
            serde_json::to_value(config).unwrap(),
            json!({"FileTools": {"read_only": false}})
        );
        for read_only in [false, true] {
            let config = BundleConfig::FileTools {
                read_only,
                search: false,
            };
            assert_eq!(config.id(), BundleId::FileTools);
            let wire = json!({"FileTools": {"read_only": read_only}});
            assert_eq!(serde_json::to_value(&config).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<BundleConfig>(wire).unwrap(),
                config
            );
        }
        for invalid in [
            json!("FileTools"),
            json!({"FileTools": null}),
            json!({"FileTools": {"read_only": null}}),
            json!({"FileTools": {"read_only": "false"}}),
            json!({"FileTools": {"read_only": 0}}),
            json!({"FileTools": {"read_only": true, "unknown": true}}),
            json!({"FileTools": {}, "unknown": true}),
        ] {
            assert!(
                serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn file_tools_search_flag_is_optional_and_omitted_when_false() {
        let config: BundleConfig =
            serde_json::from_value(json!({"FileTools": {"read_only": true, "search": true}}))
                .unwrap();
        assert_eq!(
            config,
            BundleConfig::FileTools {
                read_only: true,
                search: true,
            }
        );
        assert_eq!(
            serde_json::to_value(&config).unwrap(),
            json!({"FileTools": {"read_only": true, "search": true}})
        );
        let config = BundleConfig::FileTools {
            read_only: true,
            search: false,
        };
        assert_eq!(
            serde_json::to_value(&config).unwrap(),
            json!({"FileTools": {"read_only": true}})
        );
        assert!(
            serde_json::from_value::<BundleConfig>(json!({"FileTools": {"search": "yes"}}))
                .is_err()
        );
    }

    #[test]
    fn file_tools_schema_has_a_closed_optional_flag_defaulting_to_false() {
        let schema = serde_json::to_value(schemars::schema_for!(BundleConfig)).unwrap();
        let variant = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"].get("FileTools").is_some())
            .unwrap();
        assert_eq!(variant["additionalProperties"], false);
        assert_eq!(variant["required"], json!(["FileTools"]));
        let payload = &variant["properties"]["FileTools"];
        assert_eq!(payload["additionalProperties"], false);
        assert_eq!(payload["properties"]["read_only"]["type"], "boolean");
        assert_eq!(payload["properties"]["read_only"]["default"], false);
        assert!(payload.get("required").is_none_or(|required| {
            !required.as_array().unwrap().contains(&json!("read_only"))
        }));
        assert!(
            schema["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .any(|variant| variant["const"] == "Bash")
        );
    }

    #[test]
    fn bash_config_keeps_its_unit_form_and_accepts_the_functions_flag() {
        let plain = BundleConfig::Bash { functions: false };
        for wire in [
            json!("Bash"),
            json!({"Bash": {}}),
            json!({"Bash": {"functions": false}}),
        ] {
            let config: BundleConfig = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(config, plain, "{wire}");
        }
        assert_eq!(serde_json::to_value(&plain).unwrap(), json!("Bash"));

        let wire = json!({"Bash": {"functions": true}});
        let config: BundleConfig = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(config, BundleConfig::Bash { functions: true });
        assert_eq!(serde_json::to_value(&config).unwrap(), wire);

        for invalid in [
            json!({"Bash": {"functions": "yes"}}),
            json!({"Bash": {"unknown": true}}),
            json!({"Bash": {}, "unknown": true}),
            json!("Bash2"),
            json!(null),
        ] {
            assert!(
                serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
        // Other variants still parse through the derived forms.
        assert_eq!(
            serde_json::from_value::<BundleConfig>(json!("CodeMode")).unwrap(),
            BundleConfig::CodeMode
        );

        let schema = serde_json::to_value(schemars::schema_for!(BundleConfig)).unwrap();
        let variants = schema["oneOf"].as_array().unwrap();
        assert!(variants.iter().any(|variant| variant["const"] == "Bash"));
        assert!(
            variants
                .iter()
                .any(|variant| variant["properties"].get("Bash").is_some())
        );
    }

    #[test]
    fn interactive_bundle_payloads_default_to_true_and_roundtrip_both_flags() {
        for (name, id) in [
            ("Goal", BundleId::Goal),
            ("AskQuestion", BundleId::AskQuestion),
        ] {
            let omitted = json!({name: {}});
            let config: BundleConfig = serde_json::from_value(omitted).unwrap();
            assert_eq!(config.id(), id);
            assert_eq!(
                serde_json::to_value(config).unwrap(),
                json!({name: {"interactive_only": true}})
            );

            for interactive_only in [true, false] {
                let wire = json!({name: {"interactive_only": interactive_only}});
                let config: BundleConfig = serde_json::from_value(wire.clone()).unwrap();
                assert_eq!(config.id(), id);
                assert_eq!(serde_json::to_value(config).unwrap(), wire);
            }
            for invalid in [
                json!(name),
                json!({name: null}),
                json!({name: {"interactive_only": null}}),
                json!({name: {"interactive_only": "true"}}),
                json!({name: {"interactive_only": 1}}),
                json!({name: {"unknown": true}}),
                json!({name: {"interactive_only": false, "unknown": true}}),
                json!({name: {}, "unknown": true}),
            ] {
                assert!(
                    serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                    "{invalid}"
                );
            }
        }
    }

    #[test]
    fn interactive_bundle_schemas_describe_optional_closed_boolean_flags() {
        let schema = serde_json::to_value(schemars::schema_for!(BundleConfig)).unwrap();
        for name in ["Goal", "AskQuestion"] {
            let variant = schema["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .find(|variant| variant["properties"].get(name).is_some())
                .unwrap();
            assert_eq!(variant["additionalProperties"], false);
            assert_eq!(variant["required"], json!([name]));
            let payload = &variant["properties"][name];
            assert_eq!(payload["additionalProperties"], false);
            assert_eq!(payload["properties"]["interactive_only"]["type"], "boolean");
            assert_eq!(payload["properties"]["interactive_only"]["default"], true);
            assert!(payload.get("required").is_none_or(|required| {
                !required
                    .as_array()
                    .unwrap()
                    .contains(&json!("interactive_only"))
            }));
        }
    }

    #[test]
    fn code_mode_config_and_ids_roundtrip_as_unit_variants() {
        let wire = json!("CodeMode");
        assert_eq!(serde_json::to_value(BundleConfig::CodeMode).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<BundleConfig>(wire.clone()).unwrap(),
            BundleConfig::CodeMode
        );
        assert_eq!(serde_json::to_value(BundleId::CodeMode).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<BundleId>(wire.clone()).unwrap(),
            BundleId::CodeMode
        );
        assert_eq!(serde_json::to_value(ToolId::CodeMode).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<ToolId>(wire).unwrap(),
            ToolId::CodeMode
        );
        assert!(serde_json::from_value::<BundleConfig>(json!({"CodeMode": {}})).is_err());

        let schema = serde_json::to_value(schemars::schema_for!(BundleConfig)).unwrap();
        assert!(
            schema["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .any(|variant| variant["const"] == "CodeMode")
        );
    }

    #[test]
    fn reset_code_mode_is_a_tool_identity_not_a_separate_bundle() {
        let wire = json!("ResetCodeMode");
        assert_eq!(serde_json::to_value(ToolId::ResetCodeMode).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<ToolId>(wire.clone()).unwrap(),
            ToolId::ResetCodeMode
        );
        assert!(serde_json::from_value::<BundleConfig>(wire.clone()).is_err());
        assert!(serde_json::from_value::<BundleId>(wire).is_err());
        assert!(serde_json::from_value::<ToolId>(json!("reset_codemode")).is_err());
        assert!(serde_json::from_value::<ToolId>(json!({"ResetCodeMode": {}})).is_err());
    }

    #[test]
    fn ask_question_retains_its_tool_identity() {
        assert_eq!(
            serde_json::to_value(ToolId::AskQuestion).unwrap(),
            "AskQuestion"
        );
        assert_eq!(
            serde_json::from_value::<ToolId>(json!("AskQuestion")).unwrap(),
            ToolId::AskQuestion
        );
    }

    #[test]
    fn typed_result_configs_generate_schemas_and_preserve_retry_budgets() {
        type Output = std::collections::BTreeMap<String, u32>;
        let expected_schema = llm_api::api::ToolSchema::for_type::<Output>();
        let default = BundleConfig::typed_result::<Output>();
        assert_eq!(
            default,
            BundleConfig::TypedResult {
                schema: expected_schema.clone(),
                max_retries: DEFAULT_RESULT_RETRIES,
            }
        );
        for max_retries in [0, 1, 5] {
            let config = BundleConfig::typed_result_with_retries::<Output>(max_retries);
            assert_eq!(
                config,
                BundleConfig::TypedResult {
                    schema: expected_schema.clone(),
                    max_retries
                }
            );
            assert_eq!(config.id(), BundleId::TypedResult);
            let wire = serde_json::to_value(&config).unwrap();
            assert_eq!(wire["TypedResult"]["max_retries"], max_retries);
            assert_eq!(wire["TypedResult"]["schema"], *expected_schema.as_value());
            assert_eq!(
                serde_json::from_value::<BundleConfig>(wire).unwrap(),
                config
            );
        }
        let parsed: BundleConfig = serde_json::from_value(json!({
            "TypedResult": {"schema": {"type": "object"}},
        }))
        .unwrap();
        assert_eq!(
            parsed,
            BundleConfig::TypedResult {
                schema: json!({"type": "object"}).into(),
                max_retries: 3,
            }
        );
        for invalid in [
            json!("TypedResult"),
            json!({"TypedResult": {}}),
            json!({"TypedResult": {"schema": {}, "max_retries": -1}}),
            json!({"TypedResult": {"schema": {}, "max_retries": null}}),
            json!({"TypedResult": {"schema": {}, "max_retries": "3"}}),
            json!({"TypedResult": {"schema": {}, "unknown": true}}),
        ] {
            assert!(
                serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
        assert_eq!(
            serde_json::to_value(ToolId::RecordResult).unwrap(),
            "RecordResult"
        );
    }

    #[test]
    fn typed_result_config_schema_requires_a_schema_and_defaults_retries() {
        let schema = serde_json::to_value(schemars::schema_for!(BundleConfig)).unwrap();
        let variant = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"].get("TypedResult").is_some())
            .unwrap();
        let payload = &variant["properties"]["TypedResult"];
        assert_eq!(payload["required"], json!(["schema"]));
        assert_eq!(payload["additionalProperties"], false);
        assert_eq!(payload["properties"]["max_retries"]["default"], 3);
    }

    #[test]
    fn prompt_bundle_payload_is_required_closed_and_described_by_schema() {
        let wire = json!({"ExtraSystemPrompt": {"prompt": "Be concise."}});
        let bundle: BundleConfig = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(bundle.id(), BundleId::ExtraSystemPrompt);
        assert_eq!(serde_json::to_value(bundle).unwrap(), wire);
        for invalid in [
            json!("ExtraSystemPrompt"),
            json!({"ExtraSystemPrompt": {}}),
            json!({"ExtraSystemPrompt": {"prompt": null}}),
            json!({"ExtraSystemPrompt": {"prompt": "text", "unknown": true}}),
            json!({"ExtraSystemPrompt": {"prompt": "text"}, "unknown": true}),
        ] {
            assert!(
                serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }

        let schema = serde_json::to_value(schemars::schema_for!(BundleConfig)).unwrap();
        let prompt_variant = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"].get("ExtraSystemPrompt").is_some())
            .unwrap();
        assert_eq!(prompt_variant["additionalProperties"], false);
        let payload = &prompt_variant["properties"]["ExtraSystemPrompt"];
        assert_eq!(payload["additionalProperties"], false);
        assert_eq!(payload["required"], json!(["prompt"]));
        assert_eq!(payload["properties"]["prompt"]["type"], "string");
    }

    #[test]
    fn startup_payload_flags_default_to_true() {
        let config: BundleConfig = serde_json::from_value(json!({"Startup": {}})).unwrap();
        assert_eq!(
            config,
            BundleConfig::Startup {
                base_prompt: true,
                project_context: true,
                cwd: true,
                skills: true,
            }
        );
        let config: BundleConfig =
            serde_json::from_value(json!({"Startup": {"cwd": false}})).unwrap();
        assert_eq!(
            config,
            BundleConfig::Startup {
                base_prompt: true,
                project_context: true,
                cwd: false,
                skills: true,
            }
        );
        for invalid in [
            json!("Startup"),
            json!({"Startup": null}),
            json!({"Startup": {"skills": "true"}}),
            json!({"Startup": {"unknown": true}}),
        ] {
            assert!(
                serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
        assert_eq!(
            serde_json::to_value(BundleConfig::StopWithoutTools).unwrap(),
            json!("StopWithoutTools")
        );
    }

    fn typed() -> BundleConfig {
        BundleConfig::TypedResult {
            schema: json!({"type":"object"}).into(),
            max_retries: 3,
        }
    }

    #[test]
    fn rejects_incompatible_modes_including_skippable_goal_policy() {
        let ordinary = BundleConfig::StopWithoutTools;
        let goal = BundleConfig::Goal {
            interactive_only: true,
        };
        assert!(validate_completion_modes(&[ordinary.clone()]).is_ok());
        assert!(validate_completion_modes(&[goal.clone()]).is_ok());
        assert!(validate_completion_modes(&[typed()]).is_ok());
        assert!(validate_completion_modes(&[goal.clone(), ordinary.clone()]).is_err());
        assert!(validate_completion_modes(&[typed(), ordinary]).is_err());
        assert!(validate_completion_modes(&[goal, typed()]).is_err());
    }

    fn review() -> BundleConfig {
        BundleConfig::Review {
            model: crate::api::ModelSelection::Global,
            prompt: None,
            max_rejections: DEFAULT_REVIEW_REJECTIONS,
        }
    }

    #[test]
    fn review_is_an_exclusive_completion_mode() {
        assert!(validate_completion_modes(&[review()]).is_ok());
        for other in [
            BundleConfig::StopWithoutTools,
            BundleConfig::Goal {
                interactive_only: false,
            },
            typed(),
        ] {
            assert!(validate_completion_modes(&[review(), other]).is_err());
        }
    }

    #[test]
    fn review_payload_defaults_and_roundtrips_model_and_effort() {
        let config: BundleConfig = serde_json::from_value(json!({"Review": {}})).unwrap();
        assert_eq!(config, review());
        assert_eq!(config.id(), BundleId::Review);

        let wire = json!({"Review": {
            "model": {"Fixed": {"model": "openrouter/vendor/model", "effort": {"Fixed": "High"}}},
            "prompt": "Run the tests.",
            "max_rejections": 5
        }});
        let config: BundleConfig = serde_json::from_value(wire.clone()).unwrap();
        let BundleConfig::Review {
            model: crate::api::ModelSelection::Fixed { effort, .. },
            prompt,
            max_rejections,
        } = &config
        else {
            panic!("expected a fixed reviewer model: {config:?}");
        };
        assert_eq!(
            *effort,
            crate::api::EffortSelection::Fixed(llm_api::providers::Effort::High)
        );
        assert_eq!(prompt.as_deref(), Some("Run the tests."));
        assert_eq!(*max_rejections, 5);
        assert_eq!(serde_json::to_value(&config).unwrap(), wire);

        for invalid in [
            json!("Review"),
            json!({"Review": {"unknown": true}}),
            json!({"Review": {"max_rejections": -1}}),
        ] {
            assert!(
                serde_json::from_value::<BundleConfig>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn compaction_is_not_a_completion_mode() {
        let compact = BundleConfig::Compaction {
            reserve_tokens: 16384,
            keep_recent_tokens: 20000,
            context_window: None,
        };
        assert!(validate_completion_modes(&[compact, typed()]).is_ok());
    }
}
