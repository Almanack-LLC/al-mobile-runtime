//! N1 native host for unkernel (openspec/changes/native-host-w2c2-wasmi).
//!
//! G1 state: the pinned kernel translated by w2c2 and linked, with the C
//! trap layer and stub imports. Fibers, devices and the app API come in
//! later groups of tasks.md.

pub mod boundary;
pub mod ffi;

/// Why a guarded run ended (`un_host.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    Returned,
    Trap(Trap),
    StackExhausted,
    UnexpectedImport,
    ProcExit,
    GuestFatal,
    HostPanic,
    Other(i32),
}

/// w2c2's `Trap` enum (w2c2_base.h), in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trap {
    Unreachable,
    DivByZero,
    IntOverflow,
    InvalidConversion,
    AllocationFailed,
    UnsharedMemoryWait,
    MemoryOutOfBounds,
    TableOutOfBounds,
    UninitializedElement,
    IndirectCallTypeMismatch,
    UnalignedAtomic,
}

impl RunEnd {
    pub fn from_code(code: i32) -> RunEnd {
        use Trap::*;
        const TRAPS: [Trap; 11] = [
            Unreachable,
            DivByZero,
            IntOverflow,
            InvalidConversion,
            AllocationFailed,
            UnsharedMemoryWait,
            MemoryOutOfBounds,
            TableOutOfBounds,
            UninitializedElement,
            IndirectCallTypeMismatch,
            UnalignedAtomic,
        ];
        match code {
            0 => RunEnd::Returned,
            100 => RunEnd::StackExhausted,
            101 => RunEnd::UnexpectedImport,
            102 => RunEnd::GuestFatal,
            103 => RunEnd::ProcExit,
            104 => RunEnd::HostPanic,
            c if (1..=11).contains(&c) => RunEnd::Trap(TRAPS[(c - 1) as usize]),
            c => RunEnd::Other(c),
        }
    }
}

/// Positive control for the executable-memory audit (task 2.5): keeps the
/// probe object in the link. Built only with `UN_AUDIT_PROBE=1`.
#[cfg(un_audit_probe)]
#[used]
static AUDIT_PROBE: unsafe extern "C" fn(*mut std::ffi::c_void, usize) -> std::ffi::c_int = {
    unsafe extern "C" {
        fn un_audit_probe_exec(addr: *mut std::ffi::c_void, len: usize) -> std::ffi::c_int;
    }
    un_audit_probe_exec
};
