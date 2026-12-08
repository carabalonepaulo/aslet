use crossbeam::channel::{Receiver, Sender};
use godot::{global::printerr, meta::ToGodot};
use slab::Slab;

use crate::error::Error;
use crate::runtime::ops::backup::BackupState;
use crate::runtime::ops::batch::{batch_fetch, batch_fetch_flat, exec_batch};
use crate::runtime::ops::connection::{begin_transaction, open};
use crate::runtime::ops::query::{exec, fetch, fetch_flat};
use crate::runtime::ops::transaction::{commit, rollback};
use crate::runtime::protocol::{InputMessage, OutputMessage};
use crate::runtime::session::ConnState;

pub fn message_loop(input_receiver: Receiver<InputMessage>, output_sender: Sender<OutputMessage>) {
    let mut conn_pool: Slab<ConnState> = Slab::new();

    macro_rules! handle {
        ($task_ctx:ident, $task:expr, $output:expr) => {{
            if $task_ctx.is_canceled() {
                let _ = output_sender.send(OutputMessage::Canceled($task_ctx));
                continue;
            }

            let result = $task.map_err(Error::from);
            $task_ctx.done();
            if let Err(_) = output_sender.send($output($task_ctx, result)) {
                printerr(&["aslet instance was dropped prematurely".to_variant()]);
            }
        }};
    }

    for msg in input_receiver {
        match msg {
            InputMessage::Open(task_ctx, path) => {
                handle!(task_ctx, open(&mut conn_pool, path), OutputMessage::Open);
            }
            InputMessage::BeginTransaction(ctx, path) => {
                handle!(
                    ctx,
                    begin_transaction(&mut conn_pool, path),
                    OutputMessage::TransactionStarted
                );
            }
            InputMessage::Rollback(ctx, conn_id, state) => {
                handle!(
                    ctx,
                    rollback(&mut conn_pool, conn_id, state),
                    OutputMessage::TransactionRolledBack
                );
            }
            InputMessage::Commit(ctx, conn_id, state) => {
                handle!(
                    ctx,
                    commit(&mut conn_pool, conn_id, state),
                    OutputMessage::TransactionCommitted
                );
            }
            InputMessage::BatchExec(conn_id, ctx, query, rows) => {
                handle!(
                    ctx,
                    exec_batch(&mut conn_pool, conn_id, query, rows),
                    OutputMessage::Exec
                );
            }
            InputMessage::BatchFetch(conn_id, ctx, query, rows) => {
                handle!(
                    ctx,
                    batch_fetch(&mut conn_pool, conn_id, query, rows),
                    OutputMessage::BatchFetch
                );
            }
            InputMessage::BatchFetchFlat(conn_id, ctx, query, rows) => {
                handle!(
                    ctx,
                    batch_fetch_flat(&mut conn_pool, conn_id, query, rows),
                    OutputMessage::BatchFetchFlat
                );
            }
            InputMessage::Exec(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    exec(&mut conn_pool, conn_id, query, params),
                    OutputMessage::Exec
                );
            }
            InputMessage::Fetch(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    fetch(&mut conn_pool, conn_id, query, params),
                    OutputMessage::Fetch
                );
            }
            InputMessage::FetchFlat(conn_id, ctx, query, params) => {
                handle!(
                    ctx,
                    fetch_flat(&mut conn_pool, conn_id, query, params),
                    OutputMessage::FetchFlat
                );
            }
            InputMessage::BeginBackup(ctx, request) => {
                handle!(
                    ctx,
                    BackupState::new(request).map_err(Error::from),
                    OutputMessage::Backup
                );
            }
            InputMessage::BackupStep(ctx, mut backup) => {
                handle!(
                    ctx,
                    backup.worker().step().map(|_| backup).map_err(Error::from),
                    OutputMessage::Backup
                );
            }
            InputMessage::CloseConn(conn_id) => {
                if let None = conn_pool.try_remove(conn_id) {
                    let err_msg = format!("can't close connection, invalid id {}", conn_id);
                    printerr(&[err_msg.to_variant()]);
                }
            }
            InputMessage::Quit => break,
        }
    }
}
