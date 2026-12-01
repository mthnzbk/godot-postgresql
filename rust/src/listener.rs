use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::future::poll_fn;
use godot::builtin::{GString, PackedStringArray, VarDictionary};
use godot::prelude::*;
use parking_lot::Mutex;
use tokio::sync::{mpsc, oneshot};
use tokio_postgres::AsyncMessage;

use crate::config::{build_pg_config_from_url, build_tls_connector, PoolOptions};
use crate::result::{PostgresResult, RawQueryResult};
use crate::runtime::runtime;

enum ListenerEvent {
    Notification {
        channel: String,
        payload: String,
        process_id: i32,
    },
    Disconnected(String),
}

enum ListenerCommand {
    Listen {
        channel: String,
        reply: oneshot::Sender<RawQueryResult>,
    },
    Unlisten {
        channel: String,
        reply: oneshot::Sender<RawQueryResult>,
    },
    Stop,
}

fn quote_pg_ident(ident: &str) -> Result<String, String> {
    if ident.is_empty() || ident.len() > 63 {
        return Err("Channel name must be between 1 and 63 characters".to_string());
    }
    if ident.contains('\0') {
        return Err("Channel name must not contain null bytes".to_string());
    }
    Ok(format!("\"{}\"", ident.replace('"', "\"\"")))
}

/// Real-time PostgreSQL `LISTEN` / `NOTIFY` subscriber node.
///
/// Ideal for synchronizing events across multiple headless Godot server instances
/// (e.g., cross-server chat, matchmaking events, cache invalidation, leaderboards).
#[derive(GodotClass)]
#[class(base=Node)]
pub struct PostgresListener {
    base: Base<Node>,
    cmd_tx: Option<mpsc::UnboundedSender<ListenerCommand>>,
    events: Arc<Mutex<VecDeque<ListenerEvent>>>,
    listening: Arc<AtomicBool>,
}

#[godot_api]
impl INode for PostgresListener {
    fn init(base: Base<Node>) -> Self {
        Self {
            base,
            cmd_tx: None,
            events: Arc::new(Mutex::new(VecDeque::new())),
            listening: Arc::new(AtomicBool::new(false)),
        }
    }

    fn process(&mut self, _delta: f64) {
        self.poll();
    }

    fn exit_tree(&mut self) {
        self.stop_listening();
    }
}

#[godot_api]
impl PostgresListener {
    /// Emitted on the Godot main thread whenever PostgreSQL delivers a `NOTIFY` message.
    #[signal]
    pub fn notification_received(channel: GString, payload: GString, process_id: i32);

    /// Emitted when the listener connection closes or drops.
    #[signal]
    pub fn disconnected(reason: GString);

    /// Connects to PostgreSQL and subscribes to the given list of `LISTEN` channels.
    #[func]
    pub fn start_listening(
        &mut self,
        url: GString,
        channels: PackedStringArray,
        options: VarDictionary,
    ) -> Gd<PostgresResult> {
        self.stop_listening();

        let opts = match PoolOptions::from_dict(&options) {
            Ok(o) => o,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let (pg_config, ssl_mode) = match build_pg_config_from_url(&url.to_string(), &opts) {
            Ok(v) => v,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let tls = match build_tls_connector(ssl_mode, opts.ssl_root_cert.as_deref()) {
            Ok(t) => t,
            Err(e) => return PostgresResult::from_raw(&RawQueryResult::err(e)),
        };

        let initial_channels: Vec<String> = channels.as_slice().iter().map(|s| s.to_string()).collect();
        for ch in &initial_channels {
            if let Err(e) = quote_pg_ident(ch) {
                return PostgresResult::from_raw(&RawQueryResult::err(e));
            }
        }

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ListenerCommand>();
        let (ready_tx, ready_rx) = oneshot::channel::<RawQueryResult>();
        let events = self.events.clone();
        let listening = self.listening.clone();

        runtime().spawn(async move {
            let (client, mut connection) = match pg_config.connect(tls).await {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = ready_tx.send(RawQueryResult::pg_err(&e));
                    return;
                }
            };

            // Drive connection message loop in a dedicated task so `client.batch_execute` works concurrently
            let events_for_conn = events.clone();
            let listening_for_conn = listening.clone();
            let conn_handle = tokio::spawn(async move {
                loop {
                    let msg = poll_fn(|cx| connection.poll_message(cx)).await;
                    match msg {
                        Some(Ok(AsyncMessage::Notification(n))) => {
                            events_for_conn.lock().push_back(ListenerEvent::Notification {
                                channel: n.channel().to_string(),
                                payload: n.payload().to_string(),
                                process_id: n.process_id(),
                            });
                        }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => {
                            listening_for_conn.store(false, Ordering::Release);
                            events_for_conn
                                .lock()
                                .push_back(ListenerEvent::Disconnected(e.to_string()));
                            break;
                        }
                        None => {
                            listening_for_conn.store(false, Ordering::Release);
                            events_for_conn
                                .lock()
                                .push_back(ListenerEvent::Disconnected("Connection closed".to_string()));
                            break;
                        }
                    }
                }
            });

            // Subscribe to initial channels
            for ch in &initial_channels {
                let quoted = quote_pg_ident(ch).unwrap();
                let sql = format!("LISTEN {}", quoted);
                if let Err(e) = client.batch_execute(&sql).await {
                    conn_handle.abort();
                    let _ = ready_tx.send(RawQueryResult::pg_err(&e));
                    return;
                }
            }

            listening.store(true, Ordering::Release);
            let _ = ready_tx.send(RawQueryResult::ok_empty(0));

            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    ListenerCommand::Listen { channel, reply } => {
                        let res = match quote_pg_ident(&channel) {
                            Ok(quoted) => match client.batch_execute(&format!("LISTEN {}", quoted)).await {
                                Ok(()) => RawQueryResult::ok_empty(0),
                                Err(e) => RawQueryResult::pg_err(&e),
                            },
                            Err(e) => RawQueryResult::err(e),
                        };
                        let _ = reply.send(res);
                    }
                    ListenerCommand::Unlisten { channel, reply } => {
                        let res = match quote_pg_ident(&channel) {
                            Ok(quoted) => match client.batch_execute(&format!("UNLISTEN {}", quoted)).await {
                                Ok(()) => RawQueryResult::ok_empty(0),
                                Err(e) => RawQueryResult::pg_err(&e),
                            },
                            Err(e) => RawQueryResult::err(e),
                        };
                        let _ = reply.send(res);
                    }
                    ListenerCommand::Stop => {
                        let _ = client.batch_execute("UNLISTEN *").await;
                        break;
                    }
                }
            }

            listening.store(false, Ordering::Release);
            conn_handle.abort();
        });

        match runtime().block_on(ready_rx) {
            Ok(raw) => {
                if raw.ok {
                    self.cmd_tx = Some(cmd_tx);
                }
                PostgresResult::from_raw(&raw)
            }
            Err(_) => PostgresResult::from_raw(&RawQueryResult::err(
                "Listener background task terminated unexpectedly",
            )),
        }
    }

    /// Subscribes to an additional PostgreSQL `LISTEN` channel on the active connection.
    #[func]
    pub fn listen(&self, channel: GString) -> Gd<PostgresResult> {
        let Some(tx) = &self.cmd_tx else {
            return PostgresResult::from_raw(&RawQueryResult::err("PostgresListener is not active"));
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(ListenerCommand::Listen {
                channel: channel.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            return PostgresResult::from_raw(&RawQueryResult::err("PostgresListener disconnected"));
        }
        match runtime().block_on(reply_rx) {
            Ok(raw) => PostgresResult::from_raw(&raw),
            Err(_) => PostgresResult::from_raw(&RawQueryResult::err("Listener did not respond")),
        }
    }

    /// Unsubscribes from a PostgreSQL `LISTEN` channel.
    #[func]
    pub fn unlisten(&self, channel: GString) -> Gd<PostgresResult> {
        let Some(tx) = &self.cmd_tx else {
            return PostgresResult::from_raw(&RawQueryResult::err("PostgresListener is not active"));
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(ListenerCommand::Unlisten {
                channel: channel.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            return PostgresResult::from_raw(&RawQueryResult::err("PostgresListener disconnected"));
        }
        match runtime().block_on(reply_rx) {
            Ok(raw) => PostgresResult::from_raw(&raw),
            Err(_) => PostgresResult::from_raw(&RawQueryResult::err("Listener did not respond")),
        }
    }

    /// Stops listening and closes the dedicated PostgreSQL connection.
    #[func]
    pub fn stop_listening(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(ListenerCommand::Stop);
        }
        self.listening.store(false, Ordering::Release);
    }

    /// Returns true if the listener connection is active.
    #[func]
    pub fn is_listening(&self) -> bool {
        self.listening.load(Ordering::Acquire)
    }

    /// Drains queued notifications and emits signals on the Godot main thread.
    /// Automatically called every frame in `_process()`; can also be called manually.
    #[func]
    pub fn poll(&mut self) {
        let drained: Vec<ListenerEvent> = {
            let mut q = self.events.lock();
            q.drain(..).collect()
        };

        for ev in drained {
            match ev {
                ListenerEvent::Notification {
                    channel,
                    payload,
                    process_id,
                } => {
                    let ch = GString::from(channel.as_str());
                    let pl = GString::from(payload.as_str());
                    self.base_mut().call_deferred(
                        "emit_signal",
                        &[
                            StringName::from("notification_received").to_variant(),
                            ch.to_variant(),
                            pl.to_variant(),
                            process_id.to_variant(),
                        ],
                    );
                }
                ListenerEvent::Disconnected(reason) => {
                    self.cmd_tx = None;
                    let r = GString::from(reason.as_str());
                    self.base_mut().call_deferred(
                        "emit_signal",
                        &[
                            StringName::from("disconnected").to_variant(),
                            r.to_variant(),
                        ],
                    );
                }
            }
        }
    }
}
