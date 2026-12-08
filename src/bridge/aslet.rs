use std::time::{Duration, Instant};

use crossbeam::channel::{Receiver, RecvTimeoutError, TryRecvError};
use godot::{global::printerr, prelude::*};

use crate::{
    bridge::{conn::AsletConn, task::AsletTask, tasks::Tasks, transaction::AsletTransaction},
    error::{Error, InternalError},
    failed, ok,
    runtime::{
        TaskContext, Worker,
        protocol::{InputMessage, OutputMessage},
    },
};

/// Main entry point for interacting with the database.
///
/// Provides methods to open connections, run queries, perform batch
/// operations, manage transactions, and poll for async results.
#[derive(GodotClass)]
#[class(base=RefCounted)]
pub struct Aslet {
    tasks: Tasks,
    base: Base<RefCounted>,
    worker: Worker,
    output_receiver: Receiver<OutputMessage>,
    done_signal: StringName,
}

#[godot_api]
impl IRefCounted for Aslet {
    fn init(base: Base<RefCounted>) -> Self {
        crate::vfs::register();
        let tasks = Tasks::new();
        let (worker, output_receiver) = Worker::new();

        Self {
            base,
            tasks,
            worker,
            output_receiver,
            done_signal: StringName::from("done"),
        }
    }
}

#[godot_api]
impl Aslet {
    /// Opens a database file at the given path.
    ///
    /// Returns an [AsletTask] representing the asynchronous operation.  
    /// The task yields **once**, returning an [Array] with one of the following forms:
    ///
    /// * `[OK, db]` — database opened successfully, `db` is the [AsletConn] instance.
    /// * `[FAILED, code, errmsg]` — failed to open the database. `code` is an `int` representing the error type, and `errmsg` is a `String` containing a human-readable error message.
    ///
    /// # Parameters
    ///
    /// * `path` — Path to the database file to open.
    #[func]
    fn open(&self, path: String) -> Gd<AsletTask> {
        let (task_ctx, task) = self.tasks.create(self.to_gd());
        self.worker
            .send(InputMessage::Open(task_ctx, path.to_string()));
        task
    }

    /// Polls for completion of asynchronous tasks.
    ///
    /// The timeout is an upper bound, not a fixed delay: the method drains
    /// everything that is already available and returns immediately when there
    /// is nothing to do. If there are pending tasks but no result yet, it waits
    /// up to `timeout_ms` for the first result and then drains the rest.
    ///
    /// # Parameters
    ///
    /// * `timeout_ms` — Maximum time in milliseconds to wait for a pending
    ///   task's first result.
    #[func]
    pub fn poll(&self, timeout_ms: i64) {
        let timeout = Duration::from_millis(timeout_ms.max(0) as u64);
        let deadline = Instant::now() + timeout;
        let mut handled = false;

        loop {
            match self.output_receiver.try_recv() {
                Ok(msg) => {
                    self.handle_msg(msg);
                    handled = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }

            if Instant::now() >= deadline {
                return;
            }
        }

        // Fast path: nothing was ready and there is no task in flight.
        if handled || self.tasks.is_empty() {
            return;
        }

        let now = Instant::now();
        if now >= deadline {
            return;
        }

        // Wait for the first result up to the deadline, then drain the rest.
        match self.output_receiver.recv_timeout(deadline - now) {
            Ok(msg) => {
                self.handle_msg(msg);
                while let Ok(next) = self.output_receiver.try_recv() {
                    self.handle_msg(next);
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {}
        }
    }

    /// Benchmark-only: bind a blob raw to an in-memory statement and report
    /// the elapsed time for `iterations` bind/step/reset cycles. With
    /// `read_bytes` the query compares the blob, so SQLite must read it.
    #[func]
    fn _bench_bind_blob(
        &self,
        blob: PackedByteArray,
        iterations: i64,
        transient: bool,
        read_bytes: bool,
    ) -> i64 {
        crate::bench::bind::bench_bind_blob(
            &blob,
            iterations.max(1) as usize,
            transient,
            read_bytes,
        )
    }

    /// Benchmark-only: run `sql` and materialize results at different levels.
    #[func]
    fn _bench_fetch(
        &self,
        path: GString,
        sql: GString,
        mode: i64,
        iterations: i64,
    ) -> VarDictionary {
        crate::bench::fetch::bench_fetch(
            &path.to_string(),
            &sql.to_string(),
            mode,
            iterations.max(1) as usize,
        )
    }

    fn handle_msg(&self, msg: OutputMessage) {
        match msg {
            OutputMessage::Open(task_ctx, result) => match result {
                Ok((conn, path)) => {
                    let aslet_conn = AsletConn::new(
                        self.to_gd(),
                        conn,
                        path,
                        self.worker.clone(),
                        self.tasks.clone(),
                    );
                    self.complete_task(task_ctx, ok!(aslet_conn));
                }
                Err(err) => self.complete_task(task_ctx, failed!(err)),
            },
            OutputMessage::Exec(task_ctx, result) => {
                self.complete_task(task_ctx, result.map_or_else(|e| failed!(e), |v| ok!(v)));
            }
            OutputMessage::Fetch(task_ctx, result) => match result {
                Ok(rows) => {
                    self.complete_task(task_ctx, ok!(rows.rows, rows.columns));
                }
                Err(err) => {
                    self.complete_task(task_ctx, failed!(err));
                }
            },
            OutputMessage::FetchFlat(task_ctx, result) => match result {
                Ok(flat) => {
                    self.complete_task(task_ctx, ok!(flat.values, flat.columns, flat.width as i64));
                }
                Err(err) => {
                    self.complete_task(task_ctx, failed!(err));
                }
            },
            OutputMessage::BatchFetch(task_ctx, result) => match result {
                Ok((rows, counts)) => {
                    let counts = PackedInt64Array::from(counts);
                    self.complete_task(task_ctx, ok!(rows.rows, rows.columns, counts));
                }
                Err(err) => {
                    self.complete_task(task_ctx, failed!(err));
                }
            },
            OutputMessage::BatchFetchFlat(task_ctx, result) => match result {
                Ok((flat, counts)) => {
                    let counts = PackedInt64Array::from(counts);
                    self.complete_task(
                        task_ctx,
                        ok!(flat.values, flat.columns, flat.width as i64, counts),
                    );
                }
                Err(err) => {
                    self.complete_task(task_ctx, failed!(err));
                }
            },
            OutputMessage::TransactionStarted(task_ctx, result) => match result {
                Ok(conn) => {
                    let transaction = AsletTransaction::new(
                        self.to_gd(),
                        conn,
                        self.worker.clone(),
                        self.tasks.clone(),
                    );
                    self.complete_task(task_ctx, ok!(transaction));
                }
                Err(err) => self.complete_task(task_ctx, failed!(err)),
            },
            OutputMessage::TransactionRolledBack(task_ctx, result)
            | OutputMessage::TransactionCommitted(task_ctx, result) => {
                self.complete_task(task_ctx, result.map_or_else(|e| failed!(e), |v| ok!(v)));
            }
            OutputMessage::Backup(task_ctx, result) => match result {
                Ok(backup_state) => {
                    let main = backup_state.main();
                    main.tick();
                    if main.is_done() {
                        self.complete_task(task_ctx, ok!());
                    } else {
                        self.worker
                            .send(InputMessage::BackupStep(task_ctx, backup_state));
                    }
                }
                Err(e) => {
                    self.complete_task(task_ctx, failed!(e));
                }
            },
            OutputMessage::Canceled(task_ctx) => self.complete_task(
                task_ctx,
                failed!(Error::Internal(InternalError::TaskCanceled)),
            ),
        }
    }

    #[inline]
    fn complete_task(&self, task_ctx: TaskContext, result: Array<Variant>) {
        let task_id = task_ctx.id();
        let task = self.tasks.take(task_id);

        if let Some(mut task) = task {
            task.emit_signal(&self.done_signal, &[result.to_variant()]);
        } else {
            printerr(&[format!("invalid task {}", task_id).to_variant()]);
        }
    }
}
