//! Deploying models (DEP-1 to DEP-3).

use agata_engine::runtime::{Deployed, ModelFile, NewDeployment};
use axum::Extension;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{Answer, Api, changed};
use crate::http::body::{Parsed, from_json};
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
    #[serde(deserialize_with = "files")]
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

/// Many empty files are a short text, but take a lot of memory.
fn files<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<DeploymentFile>, D::Error> {
    struct Files;

    impl<'de> Visitor<'de> for Files {
        type Value = Vec<DeploymentFile>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of files")
        }

        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut list: A,
        ) -> Result<Vec<DeploymentFile>, A::Error> {
            let mut files = Vec::new();
            while files.len() < MAX_FILES {
                match list.next_element()? {
                    Some(file) => files.push(file),
                    None => return Ok(files),
                }
            }
            while list.next_element::<IgnoredAny>()?.is_some() {}
            Ok(files)
        }
    }
    deserializer.deserialize_seq(Files)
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
    request_body = DeploymentRequest,
    responses(
        (status = 201, description = "Everything is deployed", body = Deployment),
        (status = 422, description = "`invalid-model`: a file has errors, which are in `diagnostics`", body = Details, content_type = "application/problem+json"),
        (status = "default", description = "An error", body = Details, content_type = "application/problem+json"),
    )
)]
pub async fn deploy(
    State(api): State<Api>,
    Extension(client): Extension<Client>,
    request: Request,
) -> Answer {
    let parse = |text: &str, _: &mut _| from_json::<DeploymentRequest>(text);
    let Parsed { value, share } = api.bodies.read(client, request, parse).await?;
    let files = value.files.into_iter().map(|file| ModelFile {
        name: file.name,
        content: file.content.into_bytes(),
    });
    let deployment = NewDeployment {
        name: value.name,
        files: files.collect(),
    };
    let deployed = api
        .services()
        .deploy(api.caller(), deployment, share)
        .await?;
    changed(StatusCode::CREATED, &Deployment::from(deployed))
}
