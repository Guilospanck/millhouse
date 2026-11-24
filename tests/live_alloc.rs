//! The live parser's memory use on agent output, measured with a counting allocator (its
//! own test binary, so no other test shares the allocator).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = NOW.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
            PEAK.fetch_max(now, Ordering::SeqCst);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) };
        NOW.fetch_sub(layout.size(), Ordering::SeqCst);
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

#[test]
fn a_write_of_millions_of_lines_keeps_only_the_shown_ones() {
    // Just under the parser's line limit (each newline is 2 bytes of JSON): about 2
    // million empty lines.
    let n = 2 * 1024 * 1024 - 200;
    let content = "\n".repeat(n);
    let line =
        serde_json::json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[
        {"type":"tool_use","id":"t","name":"Write","input":{"file_path":"/a","content":content}}]}})
        .to_string()
            + "\n";
    drop(content);
    let base = NOW.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    let events = millhouse::live::events_of(&line);
    let peak = PEAK.load(Ordering::SeqCst) - base;
    match &events[..] {
        [millhouse::live::Event::Tool { diff: Some(d), .. }] => {
            assert_eq!(d.lines.len(), 20);
            assert_eq!(d.more as usize, n - 20);
        }
        e => panic!("{e:?}"),
    }
    // The parsed copy of the line is about 2 MiB; one entry kept per input line would
    // add some 50 to 75 MB.
    assert!(peak < 24 << 20, "peak {} MiB", peak >> 20);
}
