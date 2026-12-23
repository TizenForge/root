//! The interface between the ELF loader and the payload libraries.

use std::ffi::{CStr, c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// The loader interface version.
pub const ABI: u32 = 1;

/// What the host gives to `tizenforge_app_main`: the process arguments, the folders and the package folder name.
/// The pointers are valid until `tizenforge_app_main` returns.
#[repr(C)]
pub struct Host {
    /// The loader interface version. It must equal [`ABI`].
    pub abi: u32,
    /// The number of process arguments in `argv`.
    pub argc: c_int,
    /// The pointer array of the process arguments.
    pub argv: *const *const c_char,
    /// The package data directory as a NUL-terminated string.
    pub data_dir: *const c_char,
    /// The app library directory as a NUL-terminated string.
    pub app_dir: *const c_char,
    /// The package folder name as a NUL-terminated string.
    pub package: *const c_char,
}

/// Returns the process arguments after the program name.
///
/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
pub unsafe fn arguments(host: &Host) -> Vec<String> {
    let mut arguments = Vec::new();
    if !host.argv.is_null() && host.argc > 0 {
        // SAFETY: the host gives argc valid pointers in argv for the lifetime of the call.
        let entries = unsafe { std::slice::from_raw_parts(host.argv, host.argc as usize) };
        for &entry in entries {
            if !entry.is_null() {
                // SAFETY: each entry is a NUL-terminated string from the host.
                arguments.push(
                    unsafe { CStr::from_ptr(entry) }
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    if !arguments.is_empty() {
        arguments.remove(0);
    }
    arguments
}

/// Returns the process arguments after the program name as raw bytes.
///
/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
pub unsafe fn argument_bytes(host: &Host) -> Vec<Vec<u8>> {
    let mut arguments = Vec::new();
    if !host.argv.is_null() && host.argc > 0 {
        // SAFETY: the host gives argc valid pointers in argv for the lifetime of the call.
        let entries = unsafe { std::slice::from_raw_parts(host.argv, host.argc as usize) };
        for &entry in entries {
            if !entry.is_null() {
                // SAFETY: each entry is a NUL-terminated string from the host.
                arguments.push(unsafe { CStr::from_ptr(entry) }.to_bytes().to_vec());
            }
        }
    }
    if !arguments.is_empty() {
        arguments.remove(0);
    }
    arguments
}

/// Returns the package folder name when the host sets one.
///
/// # Safety
/// `host` must point to a valid [`Host`] whose pointers are valid until the call returns.
pub unsafe fn package(host: &Host) -> Option<String> {
    if host.package.is_null() {
        return None;
    }
    // SAFETY: the non-null pointer is a NUL-terminated string from the host.
    Some(
        unsafe { CStr::from_ptr(host.package) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Returns a required host string.
///
/// # Safety
/// The pointer must be null or a valid NUL-terminated string for the lifetime of the call.
pub unsafe fn text(pointer: *const c_char, name: &str) -> Result<String, String> {
    if pointer.is_null() {
        return Err(format!("the host gave no {name}"));
    }
    // SAFETY: the non-null pointer is a NUL-terminated string from the host.
    Ok(unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned())
}

/// Returns a required host path without lossy UTF-8 conversion.
///
/// # Safety
/// The pointer must be null or a valid NUL-terminated string for the lifetime of the call.
pub unsafe fn path(pointer: *const c_char, name: &str) -> Result<PathBuf, String> {
    if pointer.is_null() {
        return Err(format!("the host gave no {name}"));
    }
    // SAFETY: the non-null pointer is a NUL-terminated string from the host.
    let bytes = unsafe { CStr::from_ptr(pointer) }.to_bytes();
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use super::ABI;

    #[test]
    fn the_payload_interface_has_version_one() {
        assert_eq!(ABI, 1);
    }
}
