//! The Rust side of the import boundary (design D2).
//!
//! Every import is a C function. When it needs Rust it calls an
//! `extern "C"` function named `un_rs_*`, which wraps its body in [`call`]:
//! the body runs under `catch_unwind` and its outcome comes back as an
//! [`RsStatus`]. The C function hands the status to `un_rs_finish`
//! (`un_host.c`), which performs any trap or exit after Rust has returned.
//! Rust therefore never traps, exits or switches stacks, and no Rust frame
//! is ever left on a parked or discarded fiber.
//!
//! Naming rule: every Rust function C calls is named `un_rs_*`, so a frame
//! walk can tell such frames apart from C frames even without mangling.

use std::cell::RefCell;
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[cfg(panic = "abort")]
compile_error!("the import boundary needs panic = \"unwind\": catch_unwind turns a panic into a status (design D2)");

/// `UnRsStatus` in `un_host.h`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RsStatus {
    pub code: i32,
    pub reason: i32,
    pub value: u64,
}

const RS_OK: i32 = 0;
const RS_END: i32 = 1;
const RS_PANIC: i32 = 2;

/// How a Rust import asks C to end the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// End with a reason code from `un_host.h` (a trap or a host reason).
    Reason(i32),
    /// The guest called `proc_exit(code)`.
    Exit(u32),
}

const UN_PROC_EXIT: i32 = 103;

thread_local! {
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Runs an import's Rust body. A panic is caught and reported as
/// `UN_RS_PANIC` (the guest then ends with `UN_HOST_PANIC`); its message is
/// kept for [`last_panic_message`].
pub fn call<F: FnOnce() -> Result<u64, End>>(body: F) -> RsStatus {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(Ok(value)) => RsStatus { code: RS_OK, reason: 0, value },
        Ok(Err(End::Reason(reason))) => RsStatus { code: RS_END, reason, value: 0 },
        Ok(Err(End::Exit(code))) => RsStatus { code: RS_END, reason: UN_PROC_EXIT, value: code as u64 },
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_string());
            LAST_PANIC.with(|p| *p.borrow_mut() = Some(msg));
            drop_payload(payload);
            RsStatus { code: RS_PANIC, reason: 0, value: 0 }
        }
    }
}

/// Drops a caught panic payload without letting a panic in its destructor
/// unwind out of the boundary (it would abort at the `extern "C"` edge). A
/// payload whose destructor panics is leaked, and so is that panic's own.
fn drop_payload(payload: Box<dyn Any + Send>) {
    if let Err(second) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        std::mem::forget(second);
    }
}

/// The message of the last panic caught by [`call`] on this thread.
pub fn last_panic_message() -> Option<String> {
    LAST_PANIC.with(|p| p.borrow().clone())
}

/// Test imports for the boundary tests (`c/un_guest_test.c`, task 2.4).
/// Private: only the C test kernel calls them, by symbol; no Rust caller
/// can reach them.
mod test_hooks {
    use super::*;

    /// A panic payload whose destructor panics too.
    struct PanicsOnDrop;
    impl Drop for PanicsOnDrop {
        fn drop(&mut self) {
            panic!("panic payload's destructor panicked");
        }
    }

    /// Returns `x + 1`; panics for `x == 13`, and with a payload whose
    /// destructor panics for `x == 14`; asks for a trap-like end with reason
    /// `x - 1000` for `1000 <= x < 2000`, and for proc_exit with code
    /// `x - 2000` for `x >= 2000`.
    #[unsafe(no_mangle)]
    extern "C" fn un_rs_test_import(x: u64) -> RsStatus {
        call(|| {
            if x == 13 {
                panic!("test import panicked on {x}");
            }
            if x == 14 {
                std::panic::panic_any(PanicsOnDrop);
            }
            if x >= 2000 {
                return Err(End::Exit((x - 2000) as u32));
            }
            if x >= 1000 {
                return Err(End::Reason((x - 1000) as i32));
            }
            Ok(x + 1)
        })
    }

    unsafe extern "C" {
        fn un_guest_test_switch(prev: u64, next: u64) -> u64;
    }

    /// Negative control only: breaks the boundary rule by switching fibers
    /// with a Rust frame on the stack, so the frame-walk test can show it
    /// detects one. The test resumes the fiber so these frames return
    /// before it is freed.
    ///
    /// # Safety
    /// Only from task 2 of the test kernel's scenario 14 (the C side aborts
    /// otherwise).
    #[unsafe(no_mangle)]
    unsafe extern "C" fn un_rs_test_park_from_rust(prev: u64, next: u64) -> u64 {
        park_inner(prev, next)
    }

    #[inline(never)]
    fn park_inner(prev: u64, next: u64) -> u64 {
        let r = unsafe { un_guest_test_switch(prev, next) };
        std::hint::black_box(r)
    }
}
