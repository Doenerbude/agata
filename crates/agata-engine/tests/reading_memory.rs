//! The memory for reading the variables of a request (NFR-15, #114). In a file of its
//! own, because the allocator counts for the whole program.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use agata_engine::expr::ExprOptions;
use agata_engine::variable::{ReadBudget, read_variables, reading_memory};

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

/// `count` times the same, with commas between. `#` becomes the number.
fn repeated(count: usize, part: &str) -> String {
    let parts: Vec<_> = (0..count)
        .map(|n| part.replace('#', &n.to_string()))
        .collect();
    parts.join(",")
}

/// Everything that a variable can be made of, small and many or large and few. The
/// memory is known before anything is built, and is not far from what is needed.
#[test]
fn the_memory_is_known_before_the_variables_are_read() {
    // Lists double when they are full, so just above a power of two is the worst.
    for count in [1, 5, 3_000, 32_768, 32_769] {
        check(count);
    }
}

fn check(count: usize) {
    let list = |part: &str| format!(r#"{{"v":{{"value":[{}]}}}}"#, repeated(count, part));
    let text = |part: &str| format!(r#"{{"v":{{"value":"{}"}}}}"#, part.repeat(2 * count));
    let cases = [
        ("numbers", list("1")),
        ("fractions", list("0.1234567890123456")),
        ("decimals", list("0.1234567890123456789012345678901234")),
        ("texts", list(r#""""#)),
        ("lists", list("[]")),
        ("lists in lists", list("[[[]]]")),
        ("objects", list("{}")),
        ("small objects", list(r#"{"a":1}"#)),
        (
            "one object",
            format!(
                r#"{{"v":{{"value":{{{}}}}}}}"#,
                repeated(count, r##""#":1"##)
            ),
        ),
        (
            "variables",
            format!("{{{}}}", repeated(count, r##""#":{"value":1}"##)),
        ),
        (
            "empty variables",
            format!("{{{}}}", repeated(count, r##""#":{"value":{}}"##)),
        ),
        (
            "dates",
            format!(
                "{{{}}}",
                repeated(count, r##""#":{"type":"date","value":"2026-01-01"}"##)
            ),
        ),
        ("a text", text("abcdefgh")),
        ("prose", text("a, b: [c] ")),
        ("escapes", text(r"\u00e4\n\\")),
        ("quotes", text(r#"\",\""#)),
        ("a small one", r#"{"a":{"value":1}}"#.to_owned()),
    ];
    let options = ExprOptions::default();
    for (name, json) in cases {
        let known = reading_memory(&json);
        let before = USED.load(Ordering::Relaxed);
        PEAK.store(before, Ordering::Relaxed);
        let read = read_variables(&json, &options, &mut ReadBudget::new(usize::MAX / 4));
        let peak = PEAK.load(Ordering::Relaxed) - before;
        assert!(read.is_ok(), "{name}: {:?}", read.err());
        assert!(peak <= known, "{name}: {peak} of {known}");
        // Few values need so little that it does not matter.
        assert!(
            count < 1_000 || known <= 6 * peak,
            "{name}: {peak} of {known}"
        );
    }
}
