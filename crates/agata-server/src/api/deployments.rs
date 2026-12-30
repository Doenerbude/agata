//! Deploying models (DEP-1 to DEP-3).

use agata_engine::runtime::{Deployed, ModelFile, NewDeployment};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::idempotency::{KeyOfHead, to_answer};
use super::{Answer, Api};
use crate::http::body::{Parsed, at_most, from_json};
use crate::http::limits::Client;
use crate::http::problem::{Details, ModelDiagnostic, diagnostics};

/// Files after this many are counted, but not kept: the service refuses fewer.
const MAX_FILES: usize = 1_000;

/// Models that are deployed together.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeploymentRequest {
    /// A name for people.
    name: String,
    /// At most 100, with at most 1,000 executable processes together.
    #[serde(deserialize_with = "at_most::<_, _, MAX_FILES>")]
    files: Vec<DeploymentFile>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeploymentFile {
    /// Only once in a deployment, such as `order.bpmn`.
    name: String,
    /// The XML of the model as text.
    content: String,
}

/// What was deployed.
#[derive(Serialize, ToSchema)]
struct Deployment {
    id: Uuid,
    /// In the order of the files, and of the processes in them.
    definitions: Vec<NewDefinition>,
    /// Warnings of the models. They do not stop the deployment.
    warnings: Vec<ModelDiagnostic>,
}

/// A new version of a process.
#[derive(Serialize, ToSchema)]
struct NewDefinition {
    id: Uuid,
    /// The ID of the process in the model.
    key: String,
    /// Counts from 1 for each key.
    version: i32,
    file: String,
}

impl From<Deployed> for Deployment {
    fn from(deployed: Deployed) -> Self {
        let definitions = deployed.definitions.into_iter();
        Self {
            id: deployed.id,
            definitions: definitions
                .map(|definition| NewDefinition {
                    id: definition.id,
                    key: definition.key,
                    version: definition.version,
                    file: definition.file,
                })
                .collect(),
            warnings: diagnostics(deployed.warnings),
        }
    }
}

/// Deploys BPMN files: all of them or none.
///
/// Every executable process gets the next version of its key, also if it has not
/// changed.
#[utoipa::path(
    post, path = "/api/v1/deployments", operation_id = "createDeployment", tag = "deployments",
    params(("Idempotency-Key" = Option<String>, Header, description = "Makes it safe to repeat the request: the same one with the same key within 24 hours gets the same answer, and nothing happens twice. 1 to 255 visible ASCII characters", min_length = 1, max_length = 255)),
    request_body = DeploymentRequest,
    responses(
        (status = 201, description = "Everything is deployed", body = Deployment),
        (status = 422, description = "`invalid-model`: a file has errors, which are in `diagnostics`. `idempotency-key-reused`: the key was used for another request", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn deploy(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    request: Request,
) -> Answer {
    let key = KeyOfHead::of(&request)?;
    let parse = |text: &str, _: &mut _| {
        let value = from_json::<DeploymentRequest>(text)?;
        Ok((value, key.map(|key| key.with_body(text))))
    };
    let Parsed {
        value: (value, key),
        share,
    } = api.bodies.read(client, request, parse).await?;
    let files = value.files.into_iter().map(|file| ModelFile {
        name: file.name,
        content: file.content.into_bytes(),
    });
    let deployment = NewDeployment {
        name: value.name,
        files: files.collect(),
    };
    let answer =
        |deployed: &Deployed| to_answer(StatusCode::CREATED, &Deployment::from(deployed.clone()));
    let services = api.services();
    let deploy = |once| services.deploy(api.caller(), deployment, once, share);
    api.once(client, key, answer, deploy).await
}
