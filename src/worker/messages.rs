use crate::{
    api::transaction::TransactionState,
    backup::{BackupRequest, BackupState},
    error::Error,
    raw::RawBatch,
    tasks::TaskContext,
    types::{Columns, Row, Rows},
};

pub enum InputMessage {
    Open(TaskContext, String),
    BatchExec(usize, TaskContext, String, Result<RawBatch, Error>),
    BatchFetch(usize, TaskContext, String, Result<Rows, Error>),
    Exec(usize, TaskContext, String, Row),
    Fetch(usize, TaskContext, String, Row),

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
    Fetch(TaskContext, Result<(Rows, Columns), Error>),
    BatchFetch(TaskContext, Result<(Rows, Columns, Vec<i64>), Error>),
    TransactionStarted(TaskContext, Result<usize, Error>),
    TransactionCommitted(TaskContext, Result<(), Error>),
    TransactionRolledBack(TaskContext, Result<(), Error>),
    Backup(TaskContext, Result<BackupState, Error>),
    Canceled(TaskContext),
}
