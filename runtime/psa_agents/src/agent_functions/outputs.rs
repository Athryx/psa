//! How agent function inputs and outputs convert to each surface's forms.

use super::FunctionError;
use crate::{
    bash_functions::{CommandOutput, Json},
    tools::CodeModeResultType,
};
use psa_codemode::result_classes::TEXT_FIELD;
use serde::Serialize;
use serde_json::Value;

/// A tool result: the text the model reads, and whether it reports an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolText {
    pub text: String,
    pub error: bool,
}

/// An output a tool returns.
pub trait IntoToolResult {
    fn into_tool_result(self) -> ToolText;
}

/// How CodeMode stubs show a function's result.
#[derive(Debug, Clone)]
pub enum PythonType {
    /// A plain value with this annotation, such as `str` or `list[dict]`.
    Annotation(&'static str),
    /// An object of this class: its fields, and its text from `str()`.
    ResultClass(CodeModeResultType),
}

/// An output a CodeMode function returns.
pub trait IntoPython {
    /// Fixed per type, so stubs can name it before the function runs.
    fn python_type() -> PythonType;
    fn into_python(self) -> Value;
}

/// What a command accepts: its parsed arguments and piped input.
pub trait CommandInput: Sized + Send {
    type Args: clap::Args + clap::FromArgMatches;
    fn from_command(args: Self::Args, stdin: Option<Vec<u8>>) -> Result<Self, FunctionError>;
}

/// An input that is itself the command's arguments: one struct deriving
/// `Deserialize`, `JsonSchema` and `clap::Args` documents each argument once.
impl<T: clap::Args + clap::FromArgMatches + Send> CommandInput for T {
    type Args = T;

    fn from_command(args: T, _stdin: Option<Vec<u8>>) -> Result<Self, FunctionError> {
        Ok(args)
    }
}

/// A result that reports a failure without the call failing, such as a
/// process that exited non-zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub exit_code: i32,
}

/// A serializable result with its own text: the text for tools and bash,
/// the value for CodeMode and `--json`.
pub trait StructuredOutput: Serialize + schemars::JsonSchema + Send {
    fn render_text(&self) -> String;

    /// A failure flags the tool result as an error and sets the command's exit
    /// code; CodeMode returns the value as usual so the script can inspect it.
    fn failure(&self) -> Option<Failure> {
        None
    }
}

/// A CodeMode result class instead of a plain value: the output's fields,
/// plus its text from `str()`.
pub struct ResultClass<T>(pub T);

/// For tool-only functions whose result decides the error flag itself.
impl IntoToolResult for ToolText {
    fn into_tool_result(self) -> ToolText {
        self
    }
}

impl IntoToolResult for String {
    fn into_tool_result(self) -> ToolText {
        ToolText {
            text: self,
            error: false,
        }
    }
}

impl IntoPython for String {
    fn python_type() -> PythonType {
        PythonType::Annotation("str")
    }

    fn into_python(self) -> Value {
        Value::String(self)
    }
}

impl<T: Serialize + schemars::JsonSchema> IntoToolResult for Json<T> {
    fn into_tool_result(self) -> ToolText {
        ToolText {
            text: serde_json::to_string_pretty(&self.0).unwrap_or_default(),
            error: false,
        }
    }
}

impl<T: Serialize + schemars::JsonSchema> IntoPython for Json<T> {
    fn python_type() -> PythonType {
        PythonType::Annotation(python_annotation::<T>())
    }

    fn into_python(self) -> Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}

impl<T: StructuredOutput> IntoToolResult for T {
    fn into_tool_result(self) -> ToolText {
        ToolText {
            text: self.render_text(),
            error: self.failure().is_some(),
        }
    }
}

impl<T: StructuredOutput> IntoPython for T {
    fn python_type() -> PythonType {
        PythonType::Annotation(python_annotation::<T>())
    }

    fn into_python(self) -> Value {
        serde_json::to_value(&self).unwrap_or_default()
    }
}

impl<T: StructuredOutput> CommandOutput for T {
    const JSON: bool = true;

    fn render_text(&self) -> String {
        StructuredOutput::render_text(self)
    }

    fn exit_code(&self) -> i32 {
        self.failure().map_or(0, |failure| failure.exit_code)
    }

    fn render_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }
}

impl<T: StructuredOutput> IntoToolResult for ResultClass<T> {
    fn into_tool_result(self) -> ToolText {
        self.0.into_tool_result()
    }
}

impl<T: StructuredOutput> IntoPython for ResultClass<T> {
    fn python_type() -> PythonType {
        PythonType::ResultClass(CodeModeResultType::for_type::<T>())
    }

    fn into_python(self) -> Value {
        let text = self.0.render_text();
        let mut value = serde_json::to_value(&self.0).unwrap_or_default();
        match &mut value {
            Value::Object(fields) => {
                fields.insert(TEXT_FIELD.into(), Value::String(text));
            }
            _ => tracing::warn!("a CodeMode result class did not serialize as an object"),
        }
        value
    }
}

impl<T: StructuredOutput> CommandOutput for ResultClass<T> {
    const JSON: bool = true;

    fn render_text(&self) -> String {
        StructuredOutput::render_text(&self.0)
    }

    fn exit_code(&self) -> i32 {
        CommandOutput::exit_code(&self.0)
    }

    fn render_json(&self) -> Value {
        CommandOutput::render_json(&self.0)
    }
}

/// The Python annotation for a value of `T`, from its JSON schema.
fn python_annotation<T: schemars::JsonSchema>() -> &'static str {
    let schema = schemars::schema_for!(T);
    let schema = schema.as_value();
    let type_of = |schema: &Value| {
        schema
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| schema.get("$ref").map(|_| "object".to_owned()))
    };
    match type_of(schema).as_deref() {
        Some("array") => match schema.get("items").and_then(type_of).as_deref() {
            Some("object") => "list[dict]",
            Some("string") => "list[str]",
            Some("integer") => "list[int]",
            _ => "list",
        },
        Some("object") => "dict",
        Some("string") => "str",
        Some("integer") => "int",
        Some("number") => "float",
        Some("boolean") => "bool",
        _ => "object",
    }
}
