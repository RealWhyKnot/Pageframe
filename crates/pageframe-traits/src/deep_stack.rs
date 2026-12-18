use std::cell::Cell;

const RED_ZONE: usize = 256 * 1024;
const SEGMENT: usize = 4 * 1024 * 1024;

thread_local! {
    static FLOOR: Cell<usize> = const { Cell::new(usize::MAX) };
}

#[inline]
pub fn with_deep_stack<Output>(work: impl FnOnce() -> Output) -> Output {
    let marker = 0_u8;
    let here = std::ptr::from_ref(&marker).addr();
    if here > FLOOR.get() {
        work()
    } else {
        measure_or_grow(here, work)
    }
}

#[cold]
#[inline(never)]
fn measure_or_grow<Output>(here: usize, work: impl FnOnce() -> Output) -> Output {
    match stacker::remaining_stack() {
        Some(remaining) if remaining > RED_ZONE => {
            FLOOR.set(here.saturating_sub(remaining - RED_ZONE));
            work()
        }
        Some(_) => stacker::grow(SEGMENT, || {
            let outer = FLOOR.replace(usize::MAX);
            let output = work();
            FLOOR.set(outer);
            output
        }),
        None => {
            FLOOR.set(0);
            work()
        }
    }
}
