use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use deadpool_postgres::Pool;
use godot::builtin::{GString, VarArray};
use godot::prelude::*;
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot};

use crate::query_task::{PostgresTask, TaskState};
use crate::result::{PostgresResult, RawQueryResult};
use crate::runtime::runtime;
use crate::types::{bind_params, variants_to_pg_values, PgValue};

enum TxCommand {
    Query {
        sql: String,
        params: Vec<PgValue>,
        reply: oneshot::Sender<RawQueryResult>,
    },
    Execute {
        sql: String,
        params: Vec<PgValue>,
        reply: oneshot::Sender<RawQueryResult>,
    },
    Commit {
        reply: oneshot::Sender<RawQueryResult>,
    },
    Rollback {
        reply: oneshot::Sender<RawQueryResult>,
    },
}

/// Shared queue of pending async tasks polled by `PostgresClient::_process()` / `poll()`.
pub type PendingTaskQueue = Arc<Mutex<Vec<Gd<PostgresTask>>>>;

/// Represents an active PostgreSQL ACID transaction bound to a dedicated pooled connection.
///
/// If dropped without calling `commit()` or `commit_async()`, the transaction automatically
/// executes `ROLLBACK` before returning the connection to the pool.
#[derive(GodotClass)]
#[class(base=RefCounted)]
pub struct PostgresTransaction {
    base: Base<RefCounted>,
    sender: Option<mpsc::UnboundedSender<TxCommand>>,
    active: Arc<AtomicBool>,
    pending_tasks: Option<PendingTaskQueue>,
    init_error: Option<String>,
}

#[godot_api]
impl IRefCounted for PostgresTransaction {
    fn init(base: Base<RefCounted>) -> Self {
        Self {
            base,
            sender: None,
            active: Arc::new(AtomicBool::new(false)),
            pending_tasks: None,
            init_error: Some("Use PostgresClient.begin_transaction() to create a transaction".to_string()),
        }
    }
}

impl PostgresTransaction {
    /// Starts a new PostgreSQL transaction synchronously (`BEGIN`).
    pub fn begin(pool: Pool, pending_tasks: PendingTaskQueue) -> Gd<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel::<TxCommand>();
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let active = Arc::new(AtomicBool::new(false));
        let active_worker = active.clone();

        runtime().spawn(async move {
            let client = match pool.get().await {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("Failed to acquire pooled connection: {}", e)));
                    return;
                }
            };

            if let Err(e) = client.batch_execute("BEGIN").await {
                let _ = ready_tx.send(Err(format!("Failed to start transaction (BEGIN): {}", e)));
                return;
            }

            active_worker.store(true, Ordering::Release);
            let _ = ready_tx.send(Ok(()));

            let mut finished = false;

            while let Some(cmd) = rx.recv().await {
                match cmd {
                    TxCommand::Query { sql, params, reply } => {
                        let res = execute_query_on_client(&client, &sql, &params).await;
                        let _ = reply.send(res);
                    }
                    TxCommand::Execute { sql, params, reply } => {
                        let res = execute_command_on_client(&client, &sql, &params).await;
                        let _ = reply.send(res);
                    }
                    TxCommand::Commit { reply } => {
                        let res = match client.batch_execute("COMMIT").await {
                            Ok(()) => RawQueryResult::ok_empty(0),
                            Err(e) => RawQueryResult::pg_err(&e),
                        };
                        active_worker.store(false, Ordering::Release);
                        finished = true;
                        let _ = reply.send(res);
                        break;
                    }
                    TxCommand::Rollback { reply } => {
                        let res = match client.batch_execute("ROLLBACK").await {
                            Ok(()) => RawQueryResult::ok_empty(0),
                            Err(e) => RawQueryResult::pg_err(&e),
                        };
                        active_worker.store(false, Ordering::Release);
                        finished = true;
                        let _ = reply.send(res);
                        break;
                    }
                }
            }

            // Safety net: automatically roll back uncommitted transactions when dropped
            if !finished {
                let _ = client.batch_execute("ROLLBACK").await;
                active_worker.store(false, Ordering::Release);
            }
        });

        let init_res = runtime().block_on(ready_rx);
        match init_res {
            Ok(Ok(())) => Gd::from_init_fn(|base| Self {
                base,
                sender: Some(tx),
                active,
                pending_tasks: Some(pending_tasks),
                init_error: None,
            }),
            Ok(Err(err_msg)) => Gd::from_init_fn(|base| Self {
                base,
                sender: None,
                active,
                pending_tasks: Some(pending_tasks),
                init_error: Some(err_msg),
            }),
            Err(_) => Gd::from_init_fn(|base| Self {
                base,
                sender: None,
                active,
                pending_tasks: Some(pending_tasks),
                init_error: Some("Transaction worker terminated unexpectedly".to_string()),
            }),
        }
    }

    fn send_sync<F>(&mut self, build_cmd: F, close_after: bool) -> Gd<PostgresResult>
    where
        F: FnOnce(oneshot::Sender<RawQueryResult>) -> TxCommand,
    {
        if let Some(err) = &self.init_error {
            return PostgresResult::from_raw(&RawQueryResult::err(err.clone()));
        }

        let Some(sender) = &self.sender else {
            return PostgresResult::from_raw(&RawQueryResult::err(
                "Transaction is already closed (committed or rolled back)",
            ));
        };

        let (reply_tx, reply_rx) = oneshot::channel();
        if sender.send(build_cmd(reply_tx)).is_err() {
            self.active.store(false, Ordering::Release);
            self.sender = None;
            return PostgresResult::from_raw(&RawQueryResult::err(
                "Transaction connection closed unexpectedly",
            ));
        }

        if close_after {
            self.sender = None;
        }

        match runtime().block_on(reply_rx) {
            Ok(raw) => PostgresResult::from_raw(&raw),
            Err(_) => PostgresResult::from_raw(&RawQueryResult::err(
                "Transaction worker did not return a response",
            )),
        }
    }

    fn send_async<F>(&mut self, build_cmd: F, close_after: bool) -> Gd<PostgresTask>
    where
        F: FnOnce(oneshot::Sender<RawQueryResult>) -> TxCommand,
    {
        let state = TaskState::new();
        let task = PostgresTask::with_state(state.clone());

        if let Some(queue) = &self.pending_tasks {
            queue.lock().push(task.clone());
        }

        if let Some(err) = &self.init_error {
            state.complete(RawQueryResult::err(err.clone()));
            return task;
        }

        let Some(sender) = &self.sender else {
            state.complete(RawQueryResult::err(
                "Transaction is already closed (committed or rolled back)",
            ));
            return task;
        };

        let (reply_tx, reply_rx) = oneshot::channel();
        if sender.send(build_cmd(reply_tx)).is_err() {
            self.active.store(false, Ordering::Release);
            self.sender = None;
            state.complete(RawQueryResult::err(
                "Transaction connection closed unexpectedly",
            ));
            return task;
        }

        if close_after {
            self.sender = None;
        }

        runtime().spawn(async move {
            match reply_rx.await {
                Ok(raw) => state.complete(raw),
                Err(_) => state.complete(RawQueryResult::err(
                    "Transaction worker did not return a response",
                )),
            }
        });

        task
    }
}

async fn execute_query_on_client(
    client: &deadpool_postgres::Object,
    sql: &str,
    params: &[PgValue],
) -> RawQueryResult {
    let stmt = match client.prepare_cached(sql).await {
        Ok(s) => s,
        Err(e) => return RawQueryResult::pg_err(&e),
    };

    let bound = match bind_params(params, stmt.params()) {
        Ok(b) => b,
        Err(msg) => return RawQueryResult::err(msg),
    };

    let param_refs: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = bound
        .iter()
        .map(|b| b.as_ref() as &(dyn tokio_postgres::types::ToSql + Sync))
        .collect();

    match client.query(&stmt, &param_refs).await {
        Ok(rows) => RawQueryResult::from_rows(&rows),
        Err(e) => RawQueryResult::pg_err(&e),
    }
}

async fn execute_command_on_client(
    client: &deadpool_postgres::Object,
    sql: &str,
    params: &[PgValue],
) -> RawQueryResult {
    let stmt = match client.prepare_cached(sql).await {
        Ok(s) => s,
        Err(e) => return RawQueryResult::pg_err(&e),
    };

    let bound = match bind_params(params, stmt.params()) {
        Ok(b) => b,
        Err(msg) => return RawQueryResult::err(msg),
    };

    let param_refs: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = bound
        .iter()
        .map(|b| b.as_ref() as &(dyn tokio_postgres::types::ToSql + Sync))
        .collect();

    match client.execute(&stmt, &param_refs).await {
        Ok(affected) => RawQueryResult::ok_empty(affected),
        Err(e) => RawQueryResult::pg_err(&e),
    }
}

#[godot_api]
impl PostgresTransaction {
    /// Returns true if the transaction is open and ready to accept queries.
    #[func]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire) && self.sender.is_some()
    }

    /// Returns the initialization error if `begin_transaction()` failed, or an empty string.
    #[func]
    pub fn get_error(&self) -> GString {
        match &self.init_error {
            Some(e) => GString::from(e.as_str()),
            None => GString::new(),
        }
    }

    /// Executes a parameterized SQL query synchronously inside this transaction.
    #[func]
    pub fn query(&mut self, sql: GString, params: VarArray) -> Gd<PostgresResult> {
        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);
        self.send_sync(
            |reply| TxCommand::Query {
                sql: sql_str,
                params: pg_params,
                reply,
            },
            false,
        )
    }

    /// Executes a parameterized SQL statement synchronously inside this transaction.
    #[func]
    pub fn execute(&mut self, sql: GString, params: VarArray) -> Gd<PostgresResult> {
        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);
        self.send_sync(
            |reply| TxCommand::Execute {
                sql: sql_str,
                params: pg_params,
                reply,
            },
            false,
        )
    }

    /// Commits the transaction synchronously.
    #[func]
    pub fn commit(&mut self) -> Gd<PostgresResult> {
        self.send_sync(|reply| TxCommand::Commit { reply }, true)
    }

    /// Rolls back the transaction synchronously.
    #[func]
    pub fn rollback(&mut self) -> Gd<PostgresResult> {
        self.send_sync(|reply| TxCommand::Rollback { reply }, true)
    }

    /// Executes a parameterized SQL query asynchronously inside this transaction.
    #[func]
    pub fn query_async(&mut self, sql: GString, params: VarArray) -> Gd<PostgresTask> {
        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);
        self.send_async(
            |reply| TxCommand::Query {
                sql: sql_str,
                params: pg_params,
                reply,
            },
            false,
        )
    }

    /// Executes a parameterized SQL statement asynchronously inside this transaction.
    #[func]
    pub fn execute_async(&mut self, sql: GString, params: VarArray) -> Gd<PostgresTask> {
        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);
        self.send_async(
            |reply| TxCommand::Execute {
                sql: sql_str,
                params: pg_params,
                reply,
            },
            false,
        )
    }

    /// Commits the transaction asynchronously.
    #[func]
    pub fn commit_async(&mut self) -> Gd<PostgresTask> {
        self.send_async(|reply| TxCommand::Commit { reply }, true)
    }

    /// Rolls back the transaction asynchronously.
    #[func]
    pub fn rollback_async(&mut self) -> Gd<PostgresTask> {
        self.send_async(|reply| TxCommand::Rollback { reply }, true)
    }
}
