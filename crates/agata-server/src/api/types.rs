//! What several endpoints have in common.

use std::collections::BTreeMap;

use agata_engine::core::CommandLimits;
use agata_engine::expr::ExprOptions;
use agata_engine::runtime::Completed;
use agata_engine::services::DefinitionRef;
use agata_engine::variable::{Numbers, ReadBudget, Variable, read_variables, reading_memory};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::http::body::reserve;
use crate::http::limits::Share;
use crate::http::problem::Problem;

/// How requests become variables.
#[derive(Clone)]
pub struct Reader {
    pub options: ExprOptions,
    /// The most memory of one request.
    pub max_memory: usize,
}

impl Reader {
    /// Reads the variables of a request, after there is room for them. Afterwards, the
    /// share is for them and for `kept` bytes of other texts, and for nothing else of
    /// the request.
    pub fn read(
        &self,
        json: Option<&RawValue>,
        kept: usize,
        share: &mut Share,
    ) -> Result<BTreeMap<String, Variable>, Problem> {
        let [variables] = self.read_all([json], kept, share)?;
        Ok(variables)
    }

    /// As [`read`](Self::read), for several objects of one request. They share its limits.
    pub fn read_all<const N: usize>(
        &self,
        objects: [Option<&RawValue>; N],
        kept: usize,
        share: &mut Share,
    ) -> Result<[BTreeMap<String, Variable>; N], Problem> {
        let texts = objects.map(|json| json.map(RawValue::get));
        let memory = texts.iter().flatten().map(|json| reading_memory(json));
        let memory = memory.fold(kept, usize::saturating_add);
        reserve(share, memory, self.max_memory)?;
        let mut budget = ReadBudget::new(CommandLimits::default().max_written);
        let mut all = std::array::from_fn(|_| BTreeMap::new());
        for (variables, json) in all.iter_mut().zip(texts) {
            if let Some(json) = json {
                *variables = read_variables(json, &self.options, &mut budget)?;
            }
        }
        Ok(all)
    }
}

/// A variable of a request.
#[derive(ToSchema)]
#[schema(as = NewVariable)]
#[allow(dead_code)] // Only for the description: `read_variables` reads it.
pub struct NewVariableSchema {
    /// `null`, `bool`, `string`, `number`, `decimal`, `date`, `datetime` or `json`. Without
    /// it, a number is kept exactly, and a text stays a text.
    #[schema(rename = "type", nullable = false)]
    kind: Option<String>,
    /// Plain JSON. A `decimal`, `date` and `datetime` is a text.
    #[schema(value_type = serde_json::Value)]
    value: (),
    /// Has no effect, so that an answer can be sent back.
    #[schema(nullable = false)]
    converted: Option<bool>,
}

/// A variable of an answer.
#[derive(ToSchema)]
#[schema(as = Variable)]
#[allow(dead_code)] // Only for the description.
pub struct VariableSchema {
    /// `null`, `bool`, `string`, `number`, `decimal`, `date`, `datetime` or `json`. Whether a
    /// result is a `number` or a `decimal` depends on its value.
    #[schema(rename = "type")]
    kind: String,
    /// Not there if the variable has a `size`. Plain JSON; a `decimal`, `date` and `datetime` is a text.
    #[schema(value_type = Option<serde_json::Value>)]
    value: (),
    /// Set if a decimal or a date inside of a `json` value has become a text.
    #[schema(nullable = false)]
    converted: Option<bool>,
    /// In bytes, as the limits count it. Only without the value.
    #[schema(nullable = false)]
    size: Option<i64>,
    /// Why a value that was asked for is missing: `too-large` for an answer, or
    /// `unreadable`.
    #[schema(nullable = false)]
    omitted: Option<String>,
}

/// How an answer has numbers.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NumbersAs {
    #[default]
    Json,
    Text,
}

impl From<NumbersAs> for Numbers {
    fn from(numbers: NumbersAs) -> Self {
        match numbers {
            NumbersAs::Json => Self::Json,
            NumbersAs::Text => Self::Text,
        }
    }
}

/// A version of a process.
#[derive(Serialize, ToSchema)]
pub struct Definition {
    id: Uuid,
    /// The ID of the process in the model.
    key: String,
    /// Counts from 1 for each key.
    version: i32,
}

impl From<DefinitionRef> for Definition {
    fn from(definition: DefinitionRef) -> Self {
        let DefinitionRef { id, key, version } = definition;
        Self { id, key, version }
    }
}

/// The process instance after a change of something in it.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangedInstance {
    pub process_instance_id: Uuid,
    /// `active` or `completed`. There can be more in later versions.
    #[schema(value_type = String)]
    pub state: &'static str,
    /// Whether it can never go on, because only joins wait that nothing can reach.
    pub stuck: bool,
}

impl From<Completed> for ChangedInstance {
    fn from(completed: Completed) -> Self {
        Self {
            process_instance_id: completed.instance,
            state: state(completed),
            stuck: completed.stuck,
        }
    }
}

/// The state after a command that is no `Cancel`.
pub fn state(completed: Completed) -> &'static str {
    if completed.ended {
        "completed"
    } else {
        "active"
    }
}

/// The names of the database are not those of the API.
pub fn camel_case(name: &str) -> String {
    let mut words = name.split('_');
    let mut text = words.next().unwrap_or_default().to_owned();
    for word in words {
        let mut letters = word.chars();
        text.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        text.push_str(letters.as_str());
    }
    text
}
