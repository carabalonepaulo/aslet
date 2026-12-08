use std::ffi::{CStr, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicPtr, Ordering};

use godot::classes::FileAccess;
use godot::classes::file_access::ModeFlags;
use godot::obj::Gd;
use godot::prelude::*;
use rusqlite::ffi;

#[repr(C)]
pub(super) struct ResFile {
    _base: ffi::sqlite3_file,
    file: Option<Gd<FileAccess>>,
    len: ffi::sqlite3_int64,
}

static IO_METHODS: AtomicPtr<ffi::sqlite3_io_methods> = AtomicPtr::new(ptr::null_mut());

pub(super) fn io_methods() -> *const ffi::sqlite3_io_methods {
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

fn file_name<'a>(name: ffi::sqlite3_filename) -> Option<&'a str> {
    if name.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(name) }.to_str().ok()
}

pub(super) unsafe extern "C" fn x_open(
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

unsafe extern "C" fn x_truncate(_file: *mut ffi::sqlite3_file, _size: ffi::sqlite3_int64) -> c_int {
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
