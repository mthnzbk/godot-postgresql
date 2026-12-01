use std::sync::Arc;

use deadpool_postgres::Pool;
use godot::builtin::{GString, VarArray, VarDictionary};
use godot::prelude::*;
use parking_lot::{Mutex, RwLock};

use crate::config::{build_pg_config_from_params, build_pg_config_from_url, build_pool, PoolOptions};
use crate::query_task::{PostgresTask, TaskState};
use crate::result::{PostgresResult, RawQueryResult};
use crate::runtime::runtime;
use crate::transaction::{PendingTaskQueue, PostgresTransaction};
use crate::types::{bind_params, variants_to_pg_values, PgValue};

/// High-performance PostgreSQL client with connection pooling, non-blocking async queries,
/// prepared statement caching, ACID transactions, and TLS support for GDScript.
///
/// Recommended setup: add `PostgresClient` to your SceneTree (or as an Autoload `DB`) so
/// `_process()` automatically dispatches async query completion signals on the Godot main thread
/// in both desktop and `--headless` server builds.
#[derive(GodotClass)]
#[class(base=Node)]
pub struct PostgresClient {
    base: Base<Node>,
    pool: Arc<RwLock<Option<Pool>>>,
    pending_tasks: PendingTaskQueue,
}

#[godot_api]
impl INode for PostgresClient {
    fn init(base: Base<Node>) -> Self {
        Self {
            base,
            pool: Arc::new(RwLock::new(None)),
            pending_tasks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn process(&mut self, _delta: f64) {
        self.poll();
    }

    fn exit_tree(&mut self) {
        self.disconnect_pool();
    }
}

impl PostgresClient {
    fn get_pool(&self) -> Result<Pool, RawQueryResult> {
        self.pool
            .read()
            .clone()
            .ok_or_else(|| RawQueryResult::err("Not connected to PostgreSQL. Call connect_url() or connect_params() first."))
    }

    fn register_task(&self, state: Arc<TaskState>) -> Gd<PostgresTask> {
        let task = PostgresTask::with_state(state);
        self.pending_tasks.lock().push(task.clone());
        task
    }

    async fn run_query_internal(
        pool: Pool,
        sql: String,
        params: Vec<PgValue>,
        only_first: bool,
    ) -> RawQueryResult {
        let client = match pool.get().await {
            Ok(c) => c,
            Err(e) => return RawQueryResult::err(format!("Pool connection error: {}", e)),
        };

        let stmt = match client.prepare_cached(&sql).await {
            Ok(s) => s,
            Err(e) => return RawQueryResult::pg_err(&e),
        };

        let bound = match bind_params(&params, stmt.params()) {
            Ok(b) => b,
            Err(msg) => return RawQueryResult::err(msg),
        };

        let param_refs: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = bound
            .iter()
            .map(|b| b.as_ref() as &(dyn tokio_postgres::types::ToSql + Sync))
            .collect();

        if only_first {
            match client.query_opt(&stmt, &param_refs).await {
                Ok(Some(row)) => RawQueryResult::from_rows(&[row]),
                Ok(None) => RawQueryResult::ok_empty(0),
                Err(e) => RawQueryResult::pg_err(&e),
            }
        } else {
            match client.query(&stmt, &param_refs).await {
                Ok(rows) => RawQueryResult::from_rows(&rows),
                Err(e) => RawQueryResult::pg_err(&e),
            }
        }
    }

    async fn run_execute_internal(
        pool: Pool,
        sql: String,
        params: Vec<PgValue>,
    ) -> RawQueryResult {
        let client = match pool.get().await {
            Ok(c) => c,
            Err(e) => return RawQueryResult::err(format!("Pool connection error: {}", e)),
        };

        let stmt = match client.prepare_cached(&sql).await {
            Ok(s) => s,
            Err(e) => return RawQueryResult::pg_err(&e),
        };

        let bound = match bind_params(&params, stmt.params()) {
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

    async fn run_batch_internal(pool: Pool, sql: String) -> RawQueryResult {
        let client = match pool.get().await {
            Ok(c) => c,
            Err(e) => return RawQueryResult::err(format!("Pool connection error: {}", e)),
        };

        match client.batch_execute(&sql).await {
            Ok(()) => RawQueryResult::ok_empty(0),
            Err(e) => RawQueryResult::pg_err(&e),
        }
    }
}

#[godot_api]
impl PostgresClient {
    /// Emitted when a connection pool is successfully established and verified.
    #[signal]
    pub fn connected();

    /// Emitted when the connection pool is closed via `disconnect_pool()`.
    #[signal]
    pub fn disconnected();

    /// Emitted on the main thread whenever an async query fails.
    #[signal]
    pub fn query_error(error_message: GString, error_code: GString);

    /// Connects to PostgreSQL using a connection URL and verifies connectivity synchronously.
    ///
    /// Example URL: `postgresql://user:password@127.0.0.1:5432/gamedb?sslmode=prefer`
    /// Optional `options` Dictionary keys:
    /// - `max_pool_size` (int, default 16)
    /// - `connect_timeout_ms` (int, default 5000)
    /// - `wait_timeout_ms` (int, default 10000)
    /// - `ssl_mode` (String: `"disable"`, `"prefer"`, `"require"`, `"verify-full"`)
    /// - `ssl_root_cert` (String: path to custom PEM CA certificate)
    /// - `application_name` (String)
    #[func]
    pub fn connect_url(
        &mut self,
        url: GString,
        options: VarDictionary,
    ) -> Gd<PostgresResult> {
        let opts = match PoolOptions::from_dict(&options) {
            Ok(o) => o,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let (pg_config, ssl_mode) = match build_pg_config_from_url(&url.to_string(), &opts) {
            Ok(v) => v,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let pool = match build_pool(pg_config, ssl_mode, &opts) {
            Ok(p) => p,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        // Verify connectivity immediately with a real connection & `SELECT 1`
        let verify = runtime().block_on(async {
            let client = pool
                .get()
                .await
                .map_err(|e| RawQueryResult::err(format!("Failed to connect to PostgreSQL: {}", e)))?;
            client
                .simple_query("SELECT 1")
                .await
                .map_err(|e| RawQueryResult::pg_err(&e))?;
            Ok::<(), RawQueryResult>(())
        });

        match verify {
            Ok(()) => {
                if let Some(old) = self.pool.write().replace(pool) {
                    old.close();
                }
                self.signals().connected().emit();
                PostgresResult::from_raw(&RawQueryResult::ok_empty(0))
            }
            Err(err_raw) => PostgresResult::from_raw(&err_raw),
        }
    }

    /// Connects to PostgreSQL using individual parameters and verifies connectivity synchronously.
    #[func]
    pub fn connect_params(
        &mut self,
        host: GString,
        port: i32,
        dbname: GString,
        user: GString,
        password: GString,
        options: VarDictionary,
    ) -> Gd<PostgresResult> {
        if !(1..=65535).contains(&port) {
            return PostgresResult::from_raw(&RawQueryResult::err(
                "Port must be between 1 and 65535",
            ));
        }

        let opts = match PoolOptions::from_dict(&options) {
            Ok(o) => o,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let (pg_config, ssl_mode) = build_pg_config_from_params(
            &host.to_string(),
            port as u16,
            &dbname.to_string(),
            &user.to_string(),
            &password.to_string(),
            &opts,
        );

        let pool = match build_pool(pg_config, ssl_mode, &opts) {
            Ok(p) => p,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let verify = runtime().block_on(async {
            let client = pool
                .get()
                .await
                .map_err(|e| RawQueryResult::err(format!("Failed to connect to PostgreSQL: {}", e)))?;
            client
                .simple_query("SELECT 1")
                .await
                .map_err(|e| RawQueryResult::pg_err(&e))?;
            Ok::<(), RawQueryResult>(())
        });

        match verify {
            Ok(()) => {
                if let Some(old) = self.pool.write().replace(pool) {
                    old.close();
                }
                self.signals().connected().emit();
                PostgresResult::from_raw(&RawQueryResult::ok_empty(0))
            }
            Err(err_raw) => PostgresResult::from_raw(&err_raw),
        }
    }

    /// Connects to PostgreSQL asynchronously without blocking the Godot main thread.
    #[func]
    pub fn connect_url_async(
        &mut self,
        url: GString,
        options: VarDictionary,
    ) -> Gd<PostgresTask> {
        let state = TaskState::new();
        let task = self.register_task(state.clone());

        let opts = match PoolOptions::from_dict(&options) {
            Ok(o) => o,
            Err(e) => {
                state.complete(RawQueryResult::err(e));
                return task;
            }
        };

        let (pg_config, ssl_mode) = match build_pg_config_from_url(&url.to_string(), &opts) {
            Ok(v) => v,
            Err(e) => {
                state.complete(RawQueryResult::err(e));
                return task;
            }
        };

        let pool = match build_pool(pg_config, ssl_mode, &opts) {
            Ok(p) => p,
            Err(e) => {
                state.complete(RawQueryResult::err(e));
                return task;
            }
        };

        let pool_slot = self.pool.clone();
        runtime().spawn(async move {
            let res = match pool.get().await {
                Ok(client) => match client.simple_query("SELECT 1").await {
                    Ok(_) => {
                        if let Some(old) = pool_slot.write().replace(pool) {
                            old.close();
                        }
                        RawQueryResult::ok_empty(0)
                    }
                    Err(e) => RawQueryResult::pg_err(&e),
                },
                Err(e) => RawQueryResult::err(format!("Failed to connect to PostgreSQL: {}", e)),
            };
            state.complete(res);
        });

        task
    }

    /// Closes the connection pool and releases all pooled PostgreSQL connections.
    #[func]
    pub fn disconnect_pool(&mut self) {
        let old_pool = self.pool.write().take();
        if let Some(pool) = old_pool {
            pool.close();
            self.signals().disconnected().emit();
        }
    }

    /// Returns true if a connection pool is currently initialized.
    #[func]
    pub fn is_connected_pool(&self) -> bool {
        self.pool.read().is_some()
    }

    /// Returns live pool diagnostics (`size`, `available`, `waiting`, `max_size`).
    #[func]
    pub fn get_pool_status(&self) -> VarDictionary {
        let mut dict = VarDictionary::new();
        if let Some(pool) = self.pool.read().as_ref() {
            let st = pool.status();
            dict.set("connected", true);
            dict.set("size", st.size as i64);
            dict.set("available", st.available as i64);
            dict.set("waiting", st.waiting as i64);
            dict.set("max_size", st.max_size as i64);
        } else {
            dict.set("connected", false);
            dict.set("size", 0_i64);
            dict.set("available", 0_i64);
            dict.set("waiting", 0_i64);
            dict.set("max_size", 0_i64);
        }
        dict
    }

    /// Pings the PostgreSQL server synchronously (`SELECT 1`).
    #[func]
    pub fn ping(&self) -> Gd<PostgresResult> {
        self.query(GString::from("SELECT 1 AS ok"), VarArray::new())
    }

    /// Pings the PostgreSQL server asynchronously (`SELECT 1`).
    #[func]
    pub fn ping_async(&self) -> Gd<PostgresTask> {
        self.query_async(GString::from("SELECT 1 AS ok"), VarArray::new())
    }

    /// Executes a parameterized SQL query synchronously and returns all rows.
    /// Use `$1, $2, ...` placeholders for parameters.
    #[func]
    pub fn query(&self, sql: GString, params: VarArray) -> Gd<PostgresResult> {
        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => return PostgresResult::from_raw(&err_raw),
        };
        let pg_params = variants_to_pg_values(&params);
        let raw = runtime().block_on(Self::run_query_internal(
            pool,
            sql.to_string(),
            pg_params,
            false,
        ));
        PostgresResult::from_raw(&raw)
    }

    /// Executes a parameterized SQL query synchronously and returns at most the first row.
    #[func]
    pub fn query_one(&self, sql: GString, params: VarArray) -> Gd<PostgresResult> {
        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => return PostgresResult::from_raw(&err_raw),
        };
        let pg_params = variants_to_pg_values(&params);
        let raw = runtime().block_on(Self::run_query_internal(
            pool,
            sql.to_string(),
            pg_params,
            true,
        ));
        PostgresResult::from_raw(&raw)
    }

    /// Executes a parameterized SQL statement synchronously (INSERT/UPDATE/DELETE)
    /// and returns the affected row count in `result.affected_rows`.
    #[func]
    pub fn execute(&self, sql: GString, params: VarArray) -> Gd<PostgresResult> {
        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => return PostgresResult::from_raw(&err_raw),
        };
        let pg_params = variants_to_pg_values(&params);
        let raw = runtime().block_on(Self::run_execute_internal(pool, sql.to_string(), pg_params));
        PostgresResult::from_raw(&raw)
    }

    /// Executes one or more semicolon-separated SQL statements synchronously (ideal for schema migrations).
    #[func]
    pub fn batch_execute(&self, sql: GString) -> Gd<PostgresResult> {
        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => return PostgresResult::from_raw(&err_raw),
        };
        let raw = runtime().block_on(Self::run_batch_internal(pool, sql.to_string()));
        PostgresResult::from_raw(&raw)
    }

    /// Executes a parameterized SQL query asynchronously on the Tokio worker pool.
    /// Await `task.completed` in GDScript to receive the `PostgresResult` without stalling the main thread.
    #[func]
    pub fn query_async(&self, sql: GString, params: VarArray) -> Gd<PostgresTask> {
        let state = TaskState::new();
        let task = self.register_task(state.clone());

        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => {
                state.complete(err_raw);
                return task;
            }
        };

        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);

        runtime().spawn(async move {
            let raw = Self::run_query_internal(pool, sql_str, pg_params, false).await;
            state.complete(raw);
        });

        task
    }

    /// Executes a parameterized SQL query asynchronously and returns at most the first row.
    #[func]
    pub fn query_one_async(&self, sql: GString, params: VarArray) -> Gd<PostgresTask> {
        let state = TaskState::new();
        let task = self.register_task(state.clone());

        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => {
                state.complete(err_raw);
                return task;
            }
        };

        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);

        runtime().spawn(async move {
            let raw = Self::run_query_internal(pool, sql_str, pg_params, true).await;
            state.complete(raw);
        });

        task
    }

    /// Executes a parameterized SQL statement asynchronously (INSERT/UPDATE/DELETE).
    #[func]
    pub fn execute_async(&self, sql: GString, params: VarArray) -> Gd<PostgresTask> {
        let state = TaskState::new();
        let task = self.register_task(state.clone());

        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => {
                state.complete(err_raw);
                return task;
            }
        };

        let sql_str = sql.to_string();
        let pg_params = variants_to_pg_values(&params);

        runtime().spawn(async move {
            let raw = Self::run_execute_internal(pool, sql_str, pg_params).await;
            state.complete(raw);
        });

        task
    }

    /// Executes multiple semicolon-separated SQL statements asynchronously (e.g., migrations).
    #[func]
    pub fn batch_execute_async(&self, sql: GString) -> Gd<PostgresTask> {
        let state = TaskState::new();
        let task = self.register_task(state.clone());

        let pool = match self.get_pool() {
            Ok(p) => p,
            Err(err_raw) => {
                state.complete(err_raw);
                return task;
            }
        };

        let sql_str = sql.to_string();
        runtime().spawn(async move {
            let raw = Self::run_batch_internal(pool, sql_str).await;
            state.complete(raw);
        });

        task
    }

    /// Begins a new ACID transaction on a dedicated pooled connection.
    #[func]
    pub fn begin_transaction(&self) -> Gd<PostgresTransaction> {
        match self.get_pool() {
            Ok(pool) => PostgresTransaction::begin(pool, self.pending_tasks.clone()),
            Err(_) => Gd::from_init_fn(|base| <PostgresTransaction as IRefCounted>::init(base)),
        }
    }

    /// Polls all in-flight asynchronous tasks and emits their `completed` signals on the Godot main thread.
    /// Called automatically every frame via `_process()` when this node is in the SceneTree.
    #[func]
    pub fn poll(&mut self) {
        let tasks: Vec<Gd<PostgresTask>> = {
            let mut guard = self.pending_tasks.lock();
            if guard.is_empty() {
                return;
            }
            std::mem::take(&mut *guard)
        };

        let mut still_pending = Vec::new();
        let mut errors_to_emit: Vec<(GString, GString)> = Vec::new();

        for mut task in tasks {
            let dispatched = task.bind_mut().try_dispatch();
            if let Some(res) = dispatched {
                let r = res.bind();
                if !r.ok {
                    errors_to_emit.push((r.error_message.clone(), r.error_code.clone()));
                }
            } else {
                still_pending.push(task);
            }
        }

        if !still_pending.is_empty() {
            let mut guard = self.pending_tasks.lock();
            guard.extend(still_pending);
        }

        for (msg, code) in errors_to_emit {
            self.base_mut().call_deferred(
                "emit_signal",
                &[
                    StringName::from("query_error").to_variant(),
                    msg.to_variant(),
                    code.to_variant(),
                ],
            );
        }
    }
}
