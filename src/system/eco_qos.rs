//! Power profile & Portable Heap Page Reclamation (zero external .so dependencies)
//! Matches LastWave's portable glibc arena tuning + malloc_trim(0) so binaries
//! run seamlessly across Arch, Ubuntu, Debian, Fedora, openSUSE, NixOS, Void, etc.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn enable_eco_qos() {
    // M_MMAP_THRESHOLD = -3: direct mmap/munmap for >= 64 KiB temporary image/blur buffers
    // M_TRIM_THRESHOLD = -4; M_ARENA_MAX = -8: limit glibc arena proliferation across threads
    unsafe {
        let _ = libc::mallopt(-3, 64 * 1024);
        let _ = libc::mallopt(-4, 64 * 1024);
        let _ = libc::mallopt(-8, 2);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn enable_eco_qos() {}

/// Reclaims freed heap pages back to the Linux kernel on idle.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn trim_working_set() {
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn trim_working_set() {}
