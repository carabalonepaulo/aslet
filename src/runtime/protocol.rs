use godot::builtin::PackedStringArray;
use godot::prelude::*;

use crate::error::Error;

use super::ops::backup::{BackupRequest, BackupState};
use super::task::TaskContext;
use super::transaction::TransactionState;

/// A flat parameter array moved to the worker.
///
/// Types are validated by the bind path on the worker. Nothing is converted on
/// the main thread.
pub struct SendParams {
    pub values: VarArray,
}

// SAFETY: the array is moved to exactly one worker thread. Godot arrays use
// atomic copy-on-write references and are not accessed concurrently.
unsafe impl Send for SendParams {}

impl SendParams {
    pub fn new(values: VarArray) -> Self {
        Self { values }
    }
}

/// Nested parameter rows moved to the worker.
pub struct SendRows {
    pub rows: VarArray,
}

// SAFETY: same as `SendParams`; each entry is expected to be an `Array`.
unsafe impl Send for SendRows {}

impl SendRows {
    pub fn new(rows: VarArray) -> Self {
        Self { rows }
    }
}

/// Result rows materialized as Godot values on the worker.
pub struct GodotRows {
    pub rows: VarArray,
    pub columns: PackedStringArray,
}

// SAFETY: the value is built on the worker and moved to the main thread exactly
// once. Godot's arrays and strings are copy-on-write with atomic reference
// counts and are not touched by two threads at the same time.
unsafe impl Send for GodotRows {}

/// Flat result values in row-major order.
pub struct GodotFlatRows {
    pub values: VarArray,
    pub columns: PackedStringArray,
    pub width: usize,
}

// SAFETY: same as `GodotRows`; the flat array is built on the worker and moved
// to the main thread exactly once.
unsafe impl Send for GodotFlatRows {}

pub enum InputMessage {
    Open(TaskContext, String),
    BatchExec(usize, TaskContext, String, SendRows),
    BatchFetch(usize, TaskContext, String, SendRows),
    BatchFetchFlat(usize, TaskContext, String, SendRows),
    Exec(usize, TaskContext, String, SendParams),
    Fetch(usize, TaskContext, String, SendParams),
    FetchFlat(usize, TaskContext, String, SendParams),

    BeginTransaction(TaskContext, String),
    Rollback(TaskContext, usize, TransactionState),
    Commit(TaskContext, usize, TransactionState),
    BeginBackup(TaskContext, BackupRequest),
    BackupStep(TaskContext, BackupState),

    CloseConn(usize),
    Quit,
}

pub enum OutputMessage {
    Open(TaskContext, Result<(usize, String), Error>),
    Exec(TaskContext, Result<i64, Error>),
    Fetch(TaskContext, Result<GodotRows, Error>),
    FetchFlat(TaskContext, Result<GodotFlatRows, Error>),
    BatchFetch(TaskContext, Result<(GodotRows, Vec<i64>), Error>),
    BatchFetchFlat(TaskContext, Result<(GodotFlatRows, Vec<i64>), Error>),
    TransactionStarted(TaskContext, Result<usize, Error>),
    TransactionCommitted(TaskContext, Result<(), Error>),
    TransactionRolledBack(TaskContext, Result<(), Error>),
    Backup(TaskContext, Result<BackupState, Error>),
    Canceled(TaskContext),
}
