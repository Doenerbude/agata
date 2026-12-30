//! `agata deploy`: files become new versions of their processes (DEP-1, DEP-2).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::answer::{Diagnostic, Object};
use super::server::{KeyArgs, Lines, Printed, Server, ServerArgs, ServerError, Stop, report};
use super::{Failure, Report, is_stdin, read, to_json};

/// The most that is read of all files together. As JSON, they are longer.
const MAX_FILES_SIZE: usize = 16 * 1024 * 1024;

#[derive(clap::Args)]
pub struct DeployArgs {
    /// BPMN files that are deployed together: all of them or none. `-` is stdin
    #[arg(required = true, value_name = "FILE")]
    files: Vec<PathBuf>,
    /// Name of the deployment for people [default: the name of the first file]
    #[arg(long)]
    name: Option<String>,
    #[command(flatten)]
    key: KeyArgs,
    #[command(flatten)]
    server: ServerArgs,
}

#[derive(Serialize)]
struct Request<'a> {
    name: &'a str,
    files: &'a [File],
}

#[derive(Serialize)]
struct File {
    name: String,
    content: String,
}

#[derive(Deserialize)]
struct Deployment {
    /// Something without it is no deployment.
    #[serde(rename = "id")]
    _id: String,
    #[serde(default)]
    definitions: Vec<Definition>,
    #[serde(default)]
    warnings: Vec<Diagnostic>,
}

#[derive(Deserialize)]
struct Definition {
    id: String,
    key: String,
    version: i64,
    #[serde(default)]
    file: String,
}

pub(super) fn run(args: &DeployArgs) -> Result<Report, Failure> {
    report(deploy(args), "deployment", false, args.server.json)
}

fn deploy(args: &DeployArgs) -> Result<Report, Stop> {
    let key = args.key.get()?;
    let server = Server::new(&args.server)?;
    let files = files(&args.files)?;
    let first = files.first().map_or("", |file| &file.name);
    let request = Request {
        name: args.name.as_deref().unwrap_or(first),
        files: &files,
    };
    let body = serde_json::to_string(&request).map_err(|e| Failure::Internal(e.to_string()))?;
    let deployed: Object<Deployment> =
        server.create("/deployments", key, body, "deployed the files")?;
    if args.server.json {
        let text = to_json(&Printed {
            name: "deployment",
            value: Some(&deployed.raw),
            next: None,
            error: None,
        })?;
        return Ok(Report::new(text, true));
    }
    let mut lines = Lines::default();
    for definition in &deployed.value.definitions {
        let Definition {
            id,
            key,
            version,
            file,
        } = definition;
        lines.push(&format!(
            "deployed '{key}' version {version} from '{file}' (definition {id})"
        ))?;
    }
    for warning in &deployed.value.warnings {
        lines.push(&warning.to_text())?;
    }
    Ok(lines.done())
}

/// The files with their names, but without their folders: these say nothing on a server.
fn files(paths: &[PathBuf]) -> Result<Vec<File>, Stop> {
    let mut files: Vec<File> = Vec::new();
    let mut left = MAX_FILES_SIZE;
    for path in paths {
        let content = read(path, left)?;
        let name = if is_stdin(path) {
            "stdin.bpmn".to_owned()
        } else {
            let name = path.file_name().unwrap_or(path.as_os_str());
            name.to_string_lossy().into_owned()
        };
        left = left.checked_sub(content.len()).ok_or_else(|| {
            let message = format!("the files are larger than {MAX_FILES_SIZE} bytes together");
            ServerError::of_input("request-too-large", message)
        })?;
        let content = String::from_utf8(content).map_err(|_| {
            ServerError::of_input("not-utf8", format!("the file '{name}' is not UTF-8"))
        })?;
        if files.iter().any(|file| file.name == name) {
            let message = format!("two files have the name '{name}', which a deployment refuses");
            return Err(Failure::Usage(message).into());
        }
        files.push(File { name, content });
    }
    Ok(files)
}
