//! Messages to whatever waits for them (MSG-1, API-4, ADR-0078).

use std::collections::BTreeMap;

use agata_engine::model::identifier::IdentifierError;
use agata_engine::model::model::MAX_MESSAGE_NAME;
use agata_engine::runtime::{Completed, Message};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;
use uuid::Uuid;

use super::idempotency::{KeyOfHead, to_answer};
use super::types::{NewVariableSchema, Reader, state};
use super::{Answer, Api};
use crate::http::body::{Parsed, from_json};
use crate::http::limits::{Client, Share};
use crate::http::problem::{Details, Problem};

/// A message. Whatever waits for its name receives it, if it fits everything else that the
/// message gives. Exactly one has to fit.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)] // Only for the description of `Body`.
pub struct MessageRequest {
    /// The name in the model, at most 256 bytes.
    name: String,
    /// The business key of the process instance.
    business_key: Option<String>,
    process_instance_id: Option<Uuid>,
    /// Equal to variables of the process instance: the type and the value. `1` is equal to
    /// `1.0`, but not to `"1"`. A `null` is only equal to a variable that exists. At most 100,
    /// together with `localCorrelationVariables`.
    correlation_variables: Option<BTreeMap<String, NewVariableSchema>>,
    /// Equal to the variables that the element sees in its own scope and in those around it,
    /// such as its input parameters. Those of the process instance do not count.
    local_correlation_variables: Option<BTreeMap<String, NewVariableSchema>>,
    /// Each one changes the variable of its name, or creates one in the process instance.
    variables: Option<BTreeMap<String, NewVariableSchema>>,
    /// Only the conditions and output parameters of the element that receives the message see
    /// them. Then they are gone.
    local_variables: Option<BTreeMap<String, NewVariableSchema>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Body<'a> {
    name: String,
    business_key: Option<String>,
    process_instance_id: Option<Uuid>,
    #[serde(borrow, default)]
    correlation_variables: Option<&'a RawValue>,
    #[serde(borrow, default)]
    local_correlation_variables: Option<&'a RawValue>,
    #[serde(borrow, default)]
    variables: Option<&'a RawValue>,
    #[serde(borrow, default)]
    local_variables: Option<&'a RawValue>,
}

fn parse(
    text: &str,
    share: &mut Share,
    reader: &Reader,
    max_business_key: usize,
) -> Result<Message, Problem> {
    let body: Body<'_> = from_json(text)?;
    // The services check the rest of the name. This keeps the log and the memory small.
    if body.name.trim().len() > MAX_MESSAGE_NAME {
        let max = MAX_MESSAGE_NAME;
        return Err(Problem::message_name(&IdentifierError::TooLong { max }));
    }
    let len = body.business_key.as_ref().map_or(0, String::len);
    if len > max_business_key {
        let max = max_business_key;
        return Err(Problem::business_key(&IdentifierError::TooLong { max }));
    }
    let objects = [
        body.correlation_variables,
        body.local_correlation_variables,
        body.variables,
        body.local_variables,
    ];
    let kept = body.name.len() + len;
    let [
        correlation_variables,
        local_correlation_variables,
        variables,
        local_variables,
    ] = reader.read_all(objects, kept, share)?;
    Ok(Message {
        name: body.name,
        business_key: body.business_key,
        instance: body.process_instance_id,
        correlation_variables,
        local_correlation_variables,
        variables,
        local_variables,
    })
}

/// What has happened with a message.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct SentMessage {
    /// `received`: something has waited for it. There can be more in later versions.
    #[schema(value_type = String)]
    result: &'static str,
    /// The process instance that has received it.
    process_instance_id: Uuid,
    /// `active` or `completed`. There can be more in later versions.
    #[schema(value_type = String)]
    state: &'static str,
    /// Whether it can never go on, because only joins wait that nothing can reach.
    stuck: bool,
}

/// Sends a message to the one that waits for it.
///
/// A message catch event, a receive task or a message boundary event receives it, and its
/// process instance goes on. Nothing changes if nobody fits, or several. A message that comes
/// before its receiver waits is not kept: send it again. If the answer is lost, repeat the
/// request with the same `Idempotency-Key`.
#[utoipa::path(
    post, path = "/api/v1/messages", operation_id = "sendMessage", tag = "messages",
    params(("Idempotency-Key" = Option<String>, Header, description = "Makes it safe to repeat the request: the same one with the same key within 24 hours gets the same answer, and nothing happens twice. 1 to 255 visible ASCII characters", min_length = 1, max_length = 255)),
    request_body = MessageRequest,
    responses(
        (status = 200, description = "It was received", body = SentMessage),
        (status = 404, description = "`no-receiver`: nothing that fits waits for it", body = Details, content_type = "application/problem+json"),
        (status = 409, description = "`several-receivers`: more than one fits", body = Details, content_type = "application/problem+json"),
        (status = 422, description = "`too-many-candidates`: too many have this name, and the business key and each of the first 10 short `correlationVariables` that it gives. `execution-failed`: the process cannot go on, and the element still waits. `idempotency-key-reused`: the key was used for another request", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn send(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    request: Request,
) -> Answer {
    let reader = api.reader();
    let key = KeyOfHead::of(&request)?;
    let parse = move |text: &str, share: &mut Share| {
        let max_business_key = reader.options.max_identifier_len;
        let message = parse(text, share, &reader, max_business_key)?;
        Ok((message, key.map(|key| key.with_body(text))))
    };
    let Parsed {
        value: (message, key),
        share,
    } = api.bodies.read(client, request, parse).await?;
    let answer = |completed: &Completed| {
        let answer = SentMessage {
            result: "received",
            process_instance_id: completed.instance,
            state: state(*completed),
            stuck: completed.stuck,
        };
        to_answer(StatusCode::OK, &answer)
    };
    let services = api.services();
    let turn = async |left| api.lists.take(client, 1, api.limits.wait.min(left)).await;
    let send = |once| services.send_message(api.caller(), message, once, share, turn);
    api.once(client, key, answer, send).await
}
