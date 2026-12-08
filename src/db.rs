//! Connection opening policy.
//!
//! `res://` databases go through the custom read-only VFS. Everything else
//! keeps using SQLite's native VFS so `user://` keeps fsync, WAL and normal
//! file-locking behavior.

use godot::classes::ProjectSettings;
use godot::obj::Singleton;
use rusqlite::{Connection, OpenFlags};

use crate::vfs;

pub fn open_conn(path: &str, flags: OpenFlags) -> rusqlite::Result<Connection> {
    if path.starts_with("res://") {
        vfs::register();
        let read_only =
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        Connection::open_with_flags_and_vfs(path, read_only, vfs::VFS_NAME)
    } else if path == ":memory:" || path.is_empty() {
        Connection::open_with_flags(path, flags)
    } else {
        let real = ProjectSettings::singleton()
            .globalize_path(path)
            .to_string();
        Connection::open_with_flags(real, flags)
    }
}
