mod actor;
mod config;
mod server;
mod shaping;
mod tools;
mod transport;

use rmcp::ServiceExt;
use server::BrowserServer;
use transport::LifecycleStdio;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    BrowserServer::new()?
        .serve(LifecycleStdio::new())
        .await?
        .waiting()
        .await?;
    Ok(())
}

/// Test-only allocation counter. Answer-path gates assert a bound on the
/// number of heap allocations a shaped answer costs, so removing the
/// in-construction budget (and rebuilding the answer per candidate) fails them.
/// The counter is per thread, so tests that run in parallel do not share it.
#[cfg(test)]
mod allocation_counter {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
        static CALLS: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) struct Counter;

    unsafe impl GlobalAlloc for Counter {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count();
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count();
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            count();
            unsafe { System.realloc(ptr, layout, new_size) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    fn count() {
        let _ = ARMED.try_with(|armed| {
            if armed.get() {
                CALLS.with(|calls| calls.set(calls.get() + 1));
            }
        });
    }

    #[global_allocator]
    static GLOBAL: Counter = Counter;

    /// Allocations the closure makes on this thread.
    pub(super) fn count_calls<T>(work: impl FnOnce() -> T) -> (T, u64) {
        CALLS.with(|calls| calls.set(0));
        ARMED.with(|armed| armed.set(true));
        let value = work();
        ARMED.with(|armed| armed.set(false));
        (value, CALLS.with(Cell::get))
    }
}
