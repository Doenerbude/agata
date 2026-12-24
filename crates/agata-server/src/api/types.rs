//! What several endpoints have in common.

use std::collections::BTreeMap;

use agata_engine::core::CommandLimits;
use agata_engine::expr::ExprOptions;
use agata_engine::runtime::Completed;
use agata_engine::services::DefinitionRef;
use agata_engine::variable::{ReadBudget, Variable, read_variables, reading_memory};
use serde::Serialize;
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
        let json = json.map(RawValue::get);
        let memory = json.map_or(0, reading_memory).saturating_add(kept);
        reserve(share, memory, self.max_memory)?;
        let Some(json) = json else {
            return Ok(BTreeMap::new());
        };
        let mut budget = ReadBudget::new(CommandLimits::default().max_written);
        Ok(read_variables(json, &self.options, &mut budget)?)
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
