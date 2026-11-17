//! The single audited FFI boundary for the locked mimalloc v2 allocator.
//!
//! `mi_option_purge_delay` is enum value 15 in the vendored mimalloc 2.3.2
//! header, pinned by Cargo.lock and checked against the registry archive by
//! the allocator release gate. Configure it before starting worker threads.

#[cfg(all(target_os = "linux", target_env = "musl"))]
unsafe extern "C" {
    fn mi_option_set(option: std::ffi::c_int, value: std::ffi::c_long);
}

#[cfg(all(target_os = "linux", target_env = "musl"))]
const MI_OPTION_PURGE_DELAY: std::ffi::c_int = 15;

/// Promptly return freed pages to the OS instead of retaining ten milliseconds
/// of per-thread allocator residency. This is idempotent before worker startup.
pub fn configure() {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    unsafe {
        mi_option_set(MI_OPTION_PURGE_DELAY, 0);
    }
}
