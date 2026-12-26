//! BPMN files for the tests of deployments.

// Not every test file uses all of it.
#![allow(dead_code)]

use agata_engine::runtime::{ModelFile, NewDeployment};

/// A document with a process for each key and body. The first one is on line 2.
pub fn document(processes: &[(&str, &str)]) -> String {
    let processes: Vec<_> = processes
        .iter()
        .map(|(key, body)| {
            format!(r#"<bpmn:process id="{key}" isExecutable="true">{body}</bpmn:process>"#)
        })
        .collect();
    format!(
        "<bpmn:definitions xmlns:bpmn=\"http://www.omg.org/spec/BPMN/20100524/MODEL\" xmlns:camunda=\"http://camunda.org/schema/1.0/bpmn\">\n{}\n</bpmn:definitions>",
        processes.join("\n")
    )
}

/// The nodes of a process with one user task `T_<key>`.
pub fn body(key: &str, assignee: &str) -> String {
    format!(
        r#"<bpmn:startEvent id="S_{key}"/><bpmn:sequenceFlow id="F_{key}" sourceRef="S_{key}" targetRef="T_{key}"/><bpmn:userTask id="T_{key}" camunda:assignee="{assignee}"/>"#
    )
}

/// [`body`] and tasks with `size` bytes of expressions. They need far more memory
/// than their text: 900,000 bytes are above the limit for one definition.
pub fn large(key: &str, size: usize) -> String {
    const LENGTH: usize = 50_000;
    let list = "1,".repeat(LENGTH / 2 - 1);
    let tasks = (0..size / LENGTH)
        .map(|n| format!(r#"<bpmn:userTask id="L{n}_{key}" camunda:assignee="=[{list}1]"/>"#));
    body(key, "${user}") + &tasks.collect::<String>()
}

pub fn simple(key: &str) -> String {
    document(&[(key, &body(key, "${user}"))])
}

pub fn file(name: &str, content: impl Into<Vec<u8>>) -> ModelFile {
    ModelFile {
        name: name.into(),
        content: content.into(),
    }
}

pub fn deployment(files: Vec<ModelFile>) -> NewDeployment {
    NewDeployment {
        name: "test".into(),
        files,
    }
}
