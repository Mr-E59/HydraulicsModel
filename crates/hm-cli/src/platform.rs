//! Facts about the running platform recorded in dump headers.

/// glibc version string (e.g. `2.39`), or `none` on other C libraries.
pub fn glibc_version() -> String {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn gnu_get_libc_version() -> *const std::ffi::c_char;
        }
        // SAFETY: glibc returns a pointer to a static NUL-terminated string.
        let s = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) };
        s.to_string_lossy().into_owned()
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        "none".to_string()
    }
}

/// True on the D0 reference platform: x86-64 Linux with glibc 2.39.
pub fn is_reference_platform() -> bool {
    cfg!(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64")) && glibc_version() == "2.39"
}
