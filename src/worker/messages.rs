use crate::{
    api::transaction::TransactionState,
    backup::{BackupRequest, BackupState},
    error::Error,
    tasks::TaskContext,
    types::{GodotRows, SendParams, SendRows},
};

pub enum InputMessage {
    Open(TaskContext, String),
    BatchExec(usize, TaskContext, String, SendRows),
    BatchFetch(usize, TaskContext, String, SendRows),
    Exec(usize, TaskContext, String, SendParams),
    Fetch(usize, TaskContext, String, SendParams),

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
    BatchFetch(TaskContext, Result<(GodotRows, Vec<i64>), Error>),
    TransactionStarted(TaskContext, Result<usize, Error>),
    TransactionCommitted(TaskContext, Result<(), Error>),
    TransactionRolledBack(TaskContext, Result<(), Error>),
    Backup(TaskContext, Result<BackupState, Error>),
    Canceled(TaskContext),
}
