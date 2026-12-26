//! The memory for reading a request for external tasks (NFR-15, #115). In a file of its own,
//! because the allocator counts for the whole program.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;

struct Counting;

static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let used = USED.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(used, Ordering::Relaxed);
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the pointer comes from `System` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: usize = 1024 * 1024;

/// The lists of a request end before they take much memory, and so does a long body. All
/// other memory of the program, such as that of this test, counts here, too.
#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn many_short_names_take_little_memory() {
    with_server(async |test| {
        let topic = |variables: &str| {
            format!(r#"{{"topic":"a","lockDuration":1,"variables":[{variables}]}}"#)
        };
        let body = |topics: &str| format!(r#"{{"workerId":"w","topics":[{topics}]}}"#);
        let few = |length| vec![topic("\"\""); length / 50].join(",");
        let names = |length| topic(&vec!["\"\""; length / 3].join(","));
        for (body, status, code) in [
            (body(&names(200_000)), 400, "malformed-request"),
            (body(&few(200_000)), 400, "malformed-request"),
            (body(&names(4 * MIB)), 413, "request-too-large"),
            (body(&few(4 * MIB)), 413, "request-too-large"),
        ] {
            let request = request("POST", "/api/v1/external-tasks/fetch-and-lock", "", &body);
            drop(body);
            let before = USED.load(Ordering::Relaxed);
            PEAK.store(before, Ordering::Relaxed);
            let answer = raw(test.address, request.as_bytes()).await;
            let peak = PEAK.load(Ordering::Relaxed) - before;
            assert!(peak < 2 * MIB, "{} bytes: {peak}", request.len());
            answer.problem(status, code);
        }
    })
    .await;
}
