use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use godot::prelude::*;
use parking_lot::{Condvar, Mutex};

use crate::result::{PostgresResult, RawQueryResult};

/// Shared synchronization state between a Tokio background task and a `PostgresTask` Godot object.
pub struct TaskState {
    done: AtomicBool,
    result: Mutex<Option<RawQueryResult>>,
    cvar: Condvar,
}

impl TaskState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            done: AtomicBool::new(false),
            result: Mutex::new(None),
            cvar: Condvar::new(),
        })
    }

    pub fn complete(&self, res: RawQueryResult) {
        let mut guard = self.result.lock();
        *guard = Some(res);
        self.done.store(true, Ordering::Release);
        self.cvar.notify_all();
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    pub fn take_clone(&self) -> Option<RawQueryResult> {
        self.result.lock().clone()
    }

    pub fn wait_blocking(&self) -> RawQueryResult {
        let mut guard = self.result.lock();
        while guard.is_none() {
            self.cvar.wait(&mut guard);
        }
        guard.clone().unwrap()
    }
}

/// Represents an in-flight asynchronous PostgreSQL operation.
///
/// Usage in GDScript:
/// ```gdscript
/// var res: PostgresResult = await db.query_async("SELECT * FROM players").completed
/// ```
#[derive(GodotClass)]
#[class(base=RefCounted)]
pub struct PostgresTask {
    base: Base<RefCounted>,
    state: Arc<TaskState>,
    cached_result: Option<Gd<PostgresResult>>,
    emitted: bool,
}

#[godot_api]
impl IRefCounted for PostgresTask {
    fn init(base: Base<RefCounted>) -> Self {
        Self {
            base,
            state: TaskState::new(),
            cached_result: None,
            emitted: false,
        }
    }
}

impl PostgresTask {
    pub fn with_state(state: Arc<TaskState>) -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            state,
            cached_result: None,
            emitted: false,
        })
    }

    /// Called on the Godot main thread by `PostgresClient::poll()`.
    /// Returns `Some(result)` once when the task completes and its signal is emitted.
    pub fn try_dispatch(&mut self) -> Option<Gd<PostgresResult>> {
        if self.emitted {
            return None;
        }
        if !self.state.is_done() {
            return None;
        }

        let res = match &self.cached_result {
            Some(existing) => existing.clone(),
            None => {
                let raw = self.state.take_clone()?;
                let materialized = PostgresResult::from_raw(&raw);
                self.cached_result = Some(materialized.clone());
                materialized
            }
        };

        self.emitted = true;
        // Emit deferred so PostgresClient::process(&mut self) releases its Rust borrow
        // before any awaited GDScript coroutine resumes and calls methods on PostgresClient.
        self.base_mut().call_deferred(
            "emit_signal",
            &[StringName::from("completed").to_variant(), res.to_variant()],
        );
        Some(res)
    }
}

#[godot_api]
impl PostgresTask {
    /// Emitted on the Godot main thread when the asynchronous PostgreSQL operation completes.
    #[signal]
    pub fn completed(result: Gd<PostgresResult>);

    /// Returns true once the background database operation has finished.
    #[func]
    pub fn is_done(&self) -> bool {
        self.state.is_done()
    }

    /// Returns the `PostgresResult` if completed, or null if still in progress.
    #[func]
    pub fn get_result(&mut self) -> Option<Gd<PostgresResult>> {
        if let Some(existing) = &self.cached_result {
            return Some(existing.clone());
        }
        let raw = self.state.take_clone()?;
        let materialized = PostgresResult::from_raw(&raw);
        self.cached_result = Some(materialized.clone());
        Some(materialized)
    }

    /// Blocks the calling thread until the operation completes and returns the `PostgresResult`.
    /// Prefer `await task.completed` in gameplay/server loops to avoid blocking the main thread.
    #[func]
    pub fn wait(&mut self) -> Gd<PostgresResult> {
        if let Some(existing) = &self.cached_result {
            return existing.clone();
        }
        let raw = self.state.wait_blocking();
        let materialized = PostgresResult::from_raw(&raw);
        self.cached_result = Some(materialized.clone());
        materialized
    }
}
