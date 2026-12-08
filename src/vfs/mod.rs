//! Read-only SQLite VFS for `res://` databases.
//!
//! Godot's `res://` is not a real filesystem path in exported projects, so
//! SQLite's built-in VFS cannot open it. This VFS streams the database through
//! `FileAccess` without preloading it.
//!
//! Only `res://` is handled. `user://` keeps using SQLite's native VFS via
//! `ProjectSettings::globalize_path`, which preserves fsync, WAL and locking
//! semantics.
//!
//! The VFS is registered as a *named* VFS (`aslet_res`), not as the default, so
//! the engine's normal OS VFS remains available for `user://` and temp files.

use std::ffi::{CStr, c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::slice;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use godot::classes::FileAccess;
use godot::prelude::*;
use rusqlite::ffi;

mod file;
use self::file::{ResFile, x_open};

/// Name passed to `Connection::open_with_flags_and_vfs`.
pub const VFS_NAME: &str = "aslet_res";

static REGISTERED: OnceLock<()> = OnceLock::new();
static DEFAULT_VFS: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(ptr::null_mut());

/// Registers the `res://` VFS once. Safe to call repeatedly and from any thread.
pub fn register() {
    REGISTERED.get_or_init(|| unsafe {
        // Cache the built-in OS VFS before registering ours. It stays the
        // default because we pass makeDflt = 0 below.
        let _ = default_vfs();

        let vfs = Box::leak(Box::new(make_vfs()));
        let rc = ffi::sqlite3_vfs_register(vfs, 0);
        if rc != ffi::SQLITE_OK {
            eprintln!("aslet: failed to register res:// VFS (sqlite code {rc})");
        }
    });
}

fn make_vfs() -> ffi::sqlite3_vfs {
    ffi::sqlite3_vfs {
        iVersion: 1,
        szOsFile: std::mem::size_of::<ResFile>() as c_int,
        mxPathname: 4096,
        pNext: ptr::null_mut(),
        zName: c"aslet_res".as_ptr(),
        pAppData: ptr::null_mut(),
        xOpen: Some(x_open),
        xDelete: Some(x_delete),
        xAccess: Some(x_access),
        xFullPathname: Some(x_full_pathname),
        xDlOpen: None,
        xDlError: None,
        xDlSym: None,
        xDlClose: None,
        xRandomness: Some(x_randomness),
        xSleep: Some(x_sleep),
        xCurrentTime: Some(x_current_time),
        xGetLastError: Some(x_get_last_error),
        xCurrentTimeInt64: None,
        xSetSystemCall: None,
        xGetSystemCall: None,
        xNextSystemCall: None,
    }
}

fn default_vfs() -> *mut ffi::sqlite3_vfs {
    let existing = DEFAULT_VFS.load(Ordering::Acquire);
    if !existing.is_null() {
        return existing;
    }

    let found = unsafe { ffi::sqlite3_vfs_find(ptr::null()) };
    DEFAULT_VFS.store(found, Ordering::Release);
    found
}

unsafe extern "C" fn x_delete(
    _vfs: *mut ffi::sqlite3_vfs,
    _z_name: *const c_char,
    _sync_dir: c_int,
) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn x_access(
    _vfs: *mut ffi::sqlite3_vfs,
    z_name: *const c_char,
    flags: c_int,
    out: *mut c_int,
) -> c_int {
    if z_name.is_null() || out.is_null() {
        return ffi::SQLITE_IOERR;
    }

    let name = unsafe { CStr::from_ptr(z_name) };
    let Ok(name) = name.to_str() else {
        return ffi::SQLITE_IOERR;
    };

    let exists = if name.starts_with("res://") {
        catch_unwind(AssertUnwindSafe(|| {
            let path = GString::from(name);
            FileAccess::file_exists(&path)
        }))
        .unwrap_or(false)
    } else {
        false
    };

    let result = match flags {
        ffi::SQLITE_ACCESS_EXISTS | ffi::SQLITE_ACCESS_READ => c_int::from(exists),
        ffi::SQLITE_ACCESS_READWRITE => 0,
        _ => 0,
    };
    unsafe { *out = result };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_full_pathname(
    _vfs: *mut ffi::sqlite3_vfs,
    z_name: *const c_char,
    n_out: c_int,
    z_out: *mut c_char,
) -> c_int {
    if z_name.is_null() || z_out.is_null() || n_out <= 0 {
        return ffi::SQLITE_CANTOPEN;
    }

    let name = unsafe { CStr::from_ptr(z_name) }.to_bytes();
    if name.len() + 1 > n_out as usize {
        return ffi::SQLITE_CANTOPEN;
    }

    unsafe {
        ptr::copy_nonoverlapping(name.as_ptr().cast::<c_char>(), z_out, name.len());
        *z_out.add(name.len()) = 0;
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_randomness(
    _vfs: *mut ffi::sqlite3_vfs,
    n_byte: c_int,
    z_out: *mut c_char,
) -> c_int {
    if n_byte <= 0 || z_out.is_null() {
        return 0;
    }

    let default = default_vfs();
    if !default.is_null() {
        if let Some(randomness) = unsafe { (*default).xRandomness } {
            let rc = unsafe { randomness(default, n_byte, z_out) };
            if rc == n_byte {
                return rc;
            }
        }
    }

    // Fallback: not cryptographic, but enough to seed SQLite's PRNG.
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        ^ (z_out as usize as u64).rotate_left(17);

    let dst = unsafe { slice::from_raw_parts_mut(z_out.cast::<u8>(), n_byte as usize) };
    for byte in dst {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }

    n_byte
}

unsafe extern "C" fn x_sleep(_vfs: *mut ffi::sqlite3_vfs, microseconds: c_int) -> c_int {
    if microseconds > 0 {
        std::thread::sleep(Duration::from_micros(microseconds as u64));
    }
    1
}

unsafe extern "C" fn x_current_time(_vfs: *mut ffi::sqlite3_vfs, out: *mut f64) -> c_int {
    if out.is_null() {
        return ffi::SQLITE_IOERR;
    }

    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    unsafe { *out = seconds / 86_400.0 + 2_440_587.5 };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_get_last_error(
    _vfs: *mut ffi::sqlite3_vfs,
    _n_byte: c_int,
    _z_err_msg: *mut c_char,
) -> c_int {
    0
}
