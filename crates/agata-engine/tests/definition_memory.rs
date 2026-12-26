//! `Definition::memory` against what the allocator hands out (ADR-0063 point 6).
//! In a file of its own, because the allocator counts for the whole program.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use agata_engine::core::Definition;
use agata_engine::expr::ExprOptions;
use agata_model::{ParseOptions, parse_bpmn};
use common::parse;

struct Counting;

thread_local! {
    /// Bytes in use by this thread, so that other tests do not count.
    static USED: Cell<isize> = const { Cell::new(0) };
}

/// What a block takes with the bookkeeping of a common 64-bit allocator.
fn block(size: usize) -> isize {
    let size = (size + 8).next_multiple_of(16).max(32);
    isize::try_from(size).expect("a small block")
}

fn count(change: isize) {
    // Nothing is counted while the thread ends.
    let _ = USED.try_with(|used| used.set(used.get() + change));
}

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(block(layout.size()));
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count(-block(layout.size()));
        // SAFETY: the pointer comes from `System` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn task(i: usize, attributes: &str, parameter: &str) -> String {
    format!(
        r#"<bpmn:userTask id="Activity_{i}" name="Check part {i}" {attributes}><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="x">{parameter}</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:userTask>"#
    )
}

#[test]
fn the_estimate_is_near_the_memory_of_a_loaded_definition() {
    let tasks = |count: usize, attributes: &str, parameter: &str| {
        let mut body = r#"<bpmn:startEvent id="S"/>"#.to_owned();
        for i in 0..count {
            body += &task(i, attributes, parameter);
            if i > 0 {
                body += &format!(
                    r#"<bpmn:sequenceFlow id="Flow_{i}" sourceRef="Activity_{}" targetRef="Activity_{i}"/>"#,
                    i - 1
                );
            }
        }
        parse(&body)
    };
    let order = include_str!("../../agata-model/tests/fixtures/agata/feel.bpmn");
    let order = parse_bpmn(order.as_bytes(), &ParseOptions::default()).expect("valid");
    let list = |item: &str, count| format!("= [{}]", vec![item; count].join(","));
    let models = [
        ("fixture", order.processes[0].clone()),
        (
            "normal",
            tasks(
                1_000,
                r#"camunda:assignee="${reviewer}""#,
                "${order.amount}",
            ),
        ),
        (
            "literals",
            tasks(300, r#"camunda:candidateUsers="a,b,c""#, "text"),
        ),
        ("numbers", tasks(20, "", &list("1", 200))),
        ("texts", tasks(20, "", &list("\"a\"", 200))),
        ("names", tasks(20, "", &list("a", 200))),
        ("negated", tasks(20, "", &list("-a", 200))),
        ("compared", tasks(20, "", &list("a=b", 200))),
        (
            "added",
            tasks(20, "", &format!("= {}", vec!["a"; 200].join("+"))),
        ),
        ("called", tasks(20, "", &list("abs(a)", 200))),
        (
            "conditional",
            tasks(20, "", &list("if a then b else c", 100)),
        ),
        ("contexts", tasks(20, "", &list("{a:b}", 200))),
        ("loops", tasks(20, "", &list("for i in a return i", 100))),
        ("tested", tasks(20, "", &list("a in (&lt;1,2)", 100))),
        ("ranges", tasks(20, "", &list("[a..b]", 100))),
        (
            "types",
            tasks(20, "", &list("a instance of list&lt;number>", 100)),
        ),
        ("paths", tasks(20, "", &list("a.b[1]", 100))),
        ("dates", tasks(20, "", &list("@\"2026-01-01\"", 100))),
        (
            "nested",
            tasks(
                50,
                "",
                &format!(
                    "<camunda:list>{}</camunda:list>",
                    r#"<camunda:map><camunda:entry key="k">v</camunda:entry></camunda:map>"#
                        .repeat(100)
                ),
            ),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, process) in models {
        let (deployed, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
        let stored = deployed.encode().expect("it can be stored");
        drop(deployed);
        let before = USED.get();
        let (loaded, _) = Definition::decode(stored.format, &stored.json, &ExprOptions::default())
            .expect("readable");
        let used = usize::try_from(USED.get() - before).expect("more than before");
        let percent = loaded.memory() * 100 / used;
        println!(
            "{name}: stored {}, used {used} ({:.1} times), estimated {percent} %",
            stored.json.len(),
            used as f64 / stored.json.len() as f64,
        );
        if !(90..=115).contains(&percent) {
            wrong.push((name, percent));
        }
    }
    assert_eq!(wrong, []);
}
