//! Read-only SQLite VFS for `res://` databases.
//!
//! Godot's `res://` is not a real filesystem path in exported projects, so
//! SQLite's built-in VFS cannot open it. This VFS preloads the database through
//! `FileAccess` and serves SQLite reads from memory.
//!
//! Only `res://` is handled. `user://` keeps using SQLite's native VFS via
//! `ProjectSettings::globalize_path`, which preserves fsync, WAL and locking
//! semantics.
//!
//! The VFS is registered as a *named* VFS (`aslet_res`), not as the default, so
//! the engine's normal OS VFS remains available for `user://` and temp files.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use godot::classes::FileAccess;
use godot::classes::file_access::ModeFlags;
use godot::obj::Gd;
use godot::prelude::*;
use rusqlite::ffi;

/// Name passed to `Connection::open_with_flags_and_vfs`.
pub const VFS_NAME: &str = "aslet_res";

static REGISTERED: OnceLock<()> = OnceLock::new();
static DEFAULT_VFS: AtomicPtr<ffi::sqlite3_vfs> = AtomicPtr::new(ptr::null_mut());
static IO_METHODS: AtomicPtr<ffi::sqlite3_io_methods> = AtomicPtr::new(ptr::null_mut());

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

#[repr(C)]
struct ResFile {
    _base: ffi::sqlite3_file,
    file: Option<Gd<FileAccess>>,
    len: ffi::sqlite3_int64,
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

fn io_methods() -> *const ffi::sqlite3_io_methods {
    let existing = IO_METHODS.load(Ordering::Acquire);
    if !existing.is_null() {
        return existing;
    }

    let methods = Box::leak(Box::new(ffi::sqlite3_io_methods {
        iVersion: 1,
        xClose: Some(x_close),
        xRead: Some(x_read),
        xWrite: Some(x_write),
        xTruncate: Some(x_truncate),
        xSync: Some(x_sync),
        xFileSize: Some(x_file_size),
        xLock: Some(x_lock),
        xUnlock: Some(x_unlock),
        xCheckReservedLock: Some(x_check_reserved_lock),
        xFileControl: Some(x_file_control),
        xSectorSize: Some(x_sector_size),
        xDeviceCharacteristics: Some(x_device_characteristics),
        xShmMap: None,
        xShmLock: None,
        xShmBarrier: None,
        xShmUnmap: None,
        xFetch: None,
        xUnfetch: None,
    }));

    IO_METHODS.store(methods, Ordering::Release);
    methods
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

fn file_name<'a>(name: ffi::sqlite3_filename) -> Option<&'a str> {
    if name.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(name) }.to_str().ok()
}

unsafe extern "C" fn x_open(
    _vfs: *mut ffi::sqlite3_vfs,
    z_name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    if file.is_null() {
        return ffi::SQLITE_CANTOPEN;
    }

    // res:// is read-only.
    if flags & (ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE) != 0 {
        return ffi::SQLITE_READONLY;
    }

    let Some(name) = file_name(z_name) else {
        return ffi::SQLITE_CANTOPEN;
    };
    if !name.starts_with("res://") {
        return ffi::SQLITE_CANTOPEN;
    }

    let opened = catch_unwind(AssertUnwindSafe(|| {
        let path = GString::from(name);
        FileAccess::open(&path, ModeFlags::READ)
    }));

    let Some(Some(access)) = opened.ok() else {
        return ffi::SQLITE_CANTOPEN;
    };

    let res = ResFile {
        _base: ffi::sqlite3_file {
            pMethods: io_methods(),
        },
        len: access.get_length() as ffi::sqlite3_int64,
        file: Some(access),
    };
    unsafe { ptr::write(file.cast::<ResFile>(), res) };

    if !out_flags.is_null() {
        unsafe { *out_flags = flags };
    }

    ffi::SQLITE_OK
}

fn res_file<'a>(file: *mut ffi::sqlite3_file) -> Option<&'a ResFile> {
    if file.is_null() {
        return None;
    }
    Some(unsafe { &*file.cast::<ResFile>() })
}

fn res_file_mut<'a>(file: *mut ffi::sqlite3_file) -> Option<&'a mut ResFile> {
    if file.is_null() {
        return None;
    }
    Some(unsafe { &mut *file.cast::<ResFile>() })
}

unsafe extern "C" fn x_close(file: *mut ffi::sqlite3_file) -> c_int {
    if !file.is_null() {
        unsafe {
            let res = &mut *file.cast::<ResFile>();
            if let Some(mut access) = res.file.take() {
                access.close();
            }
            (*file).pMethods = ptr::null();
        }
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_read(
    file: *mut ffi::sqlite3_file,
    buf: *mut c_void,
    amt: c_int,
    offset: ffi::sqlite3_int64,
) -> c_int {
    let Some(res) = res_file_mut(file) else {
        return ffi::SQLITE_IOERR_READ;
    };
    if amt < 0 || offset < 0 || buf.is_null() {
        return ffi::SQLITE_IOERR_READ;
    }

    let want = amt as usize;
    if want == 0 {
        return ffi::SQLITE_OK;
    }

    let Some(access) = res.file.as_mut() else {
        return ffi::SQLITE_IOERR_READ;
    };

    access.seek(offset as u64);
    let dst = unsafe { slice::from_raw_parts_mut(buf.cast::<u8>(), want) };
    let read = unsafe {
        godot::sys::interface_fn!(file_access_get_buffer)(
            access.obj_sys(),
            dst.as_mut_ptr(),
            want as u64,
        )
    } as usize;

    if read < want {
        dst[read..].fill(0);
        ffi::SQLITE_IOERR_SHORT_READ
    } else {
        ffi::SQLITE_OK
    }
}

unsafe extern "C" fn x_write(
    _file: *mut ffi::sqlite3_file,
    _buf: *const c_void,
    _amt: c_int,
    _offset: ffi::sqlite3_int64,
) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn x_truncate(
    _file: *mut ffi::sqlite3_file,
    _size: ffi::sqlite3_int64,
) -> c_int {
    ffi::SQLITE_READONLY
}

unsafe extern "C" fn x_sync(_file: *mut ffi::sqlite3_file, _flags: c_int) -> c_int {
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_file_size(
    file: *mut ffi::sqlite3_file,
    size: *mut ffi::sqlite3_int64,
) -> c_int {
    let Some(res) = res_file(file) else {
        return ffi::SQLITE_IOERR_FSTAT;
    };
    if size.is_null() {
        return ffi::SQLITE_IOERR_FSTAT;
    }
    unsafe { *size = res.len };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_lock(_file: *mut ffi::sqlite3_file, level: c_int) -> c_int {
    if level == ffi::SQLITE_LOCK_SHARED {
        ffi::SQLITE_OK
    } else {
        ffi::SQLITE_READONLY
    }
}

unsafe extern "C" fn x_unlock(_file: *mut ffi::sqlite3_file, _level: c_int) -> c_int {
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_check_reserved_lock(
    _file: *mut ffi::sqlite3_file,
    out: *mut c_int,
) -> c_int {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_file_control(
    _file: *mut ffi::sqlite3_file,
    op: c_int,
    arg: *mut c_void,
) -> c_int {
    if op == ffi::SQLITE_FCNTL_LOCKSTATE {
        if !arg.is_null() {
            unsafe { *arg.cast::<c_int>() = ffi::SQLITE_LOCK_NONE };
        }
        return ffi::SQLITE_OK;
    }
    ffi::SQLITE_NOTFOUND
}

unsafe extern "C" fn x_sector_size(_file: *mut ffi::sqlite3_file) -> c_int {
    4096
}

unsafe extern "C" fn x_device_characteristics(_file: *mut ffi::sqlite3_file) -> c_int {
    0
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
