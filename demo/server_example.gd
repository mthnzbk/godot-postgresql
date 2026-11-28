extends Node
## Production-oriented Godot 4 Headless Dedicated Server pattern using GodotPostgreSQL.
##
## Run on Linux or Windows headless server:
##   DATABASE_URL="postgresql://user:pass@127.0.0.1:5432/gamedb?sslmode=require" \
##   godot --headless --path . --scene res://demo/main.tscn
##
## Attach this script to an Autoload (e.g., `ServerDB`) in your dedicated server project.

signal database_ready
signal cross_server_event(channel: String, data: Dictionary)

var _client: PostgresClient
var _listener: PostgresListener
var _database_url: String = ""


func _ready() -> void:
	_client = PostgresClient.new()
	_client.name = "PostgresClient"
	add_child(_client)

	_listener = PostgresListener.new()
	_listener.name = "PostgresListener"
	add_child(_listener)
	_listener.notification_received.connect(_on_pg_notification)
	_listener.disconnected.connect(_on_listener_disconnected)

	_client.query_error.connect(func(msg: String, code: String) -> void:
		push_error("[ServerDB] SQL Error [%s]: %s" % [code, msg])
	)


func initialize(database_url: String, max_pool_size: int = 32) -> bool:
	_database_url = database_url

	# Startup connection (sync is fine during server boot before accepting players)
	var res := _client.connect_url(_database_url, {
		"max_pool_size": max_pool_size,
		"connect_timeout_ms": 5000,
		"wait_timeout_ms": 10000,
		"application_name": "godot_headless_server",
	})
	if not res.ok:
		push_error("[ServerDB] Failed to connect to PostgreSQL: %s" % res.error_message)
		return false

	# Run idempotent schema migrations at boot
	var mig := _client.batch_execute("""
		CREATE TABLE IF NOT EXISTS accounts (
			id BIGSERIAL PRIMARY KEY,
			username TEXT UNIQUE NOT NULL,
			password_hash TEXT NOT NULL,
			gold BIGINT NOT NULL DEFAULT 0,
			profile JSONB NOT NULL DEFAULT '{}'::jsonb,
			last_login_at TIMESTAMPTZ
		);
	""")
	if not mig.ok:
		push_error("[ServerDB] Schema migration failed: %s" % mig.error_message)
		return false

	# Subscribe to cross-server pub/sub channels
	var listen_res := _listener.start_listening(
		_database_url,
		PackedStringArray(["global_chat", "server_broadcast"]),
		{}
	)
	if not listen_res.ok:
		push_warning("[ServerDB] LISTEN failed (continuing without pub/sub): %s" % listen_res.error_message)

	database_ready.emit()
	return true


## Non-blocking player load (never blocks the game server tick loop!)
func load_account_async(username: String) -> Dictionary:
	var res: PostgresResult = await _client.query_one_async(
		"SELECT id, username, gold, profile, last_login_at FROM accounts WHERE username = $1",
		[username]
	).completed
	if not res.ok or res.is_empty():
		return {}
	return res.first()


## Atomic gold transfer between two players using an ACID transaction
func transfer_gold_async(from_id: int, to_id: int, amount: int) -> bool:
	if amount <= 0:
		return false

	var tx: PostgresTransaction = _client.begin_transaction()
	if not tx.is_active():
		push_error("[ServerDB] Could not begin transaction: %s" % tx.get_error())
		return false

	var debit: PostgresResult = await tx.query_one_async(
		"UPDATE accounts SET gold = gold - $1 WHERE id = $2 AND gold >= $1 RETURNING gold",
		[amount, from_id]
	).completed
	if not debit.ok or debit.is_empty():
		await tx.rollback_async().completed
		return false

	var credit: PostgresResult = await tx.execute_async(
		"UPDATE accounts SET gold = gold + $1 WHERE id = $2",
		[amount, to_id]
	).completed
	if not credit.ok or credit.affected_rows != 1:
		await tx.rollback_async().completed
		return false

	var committed: PostgresResult = await tx.commit_async().completed
	return committed.ok


## Broadcast a JSON payload to all connected headless Godot servers via PostgreSQL NOTIFY
func broadcast_event_async(channel: String, payload: Dictionary) -> bool:
	var res: PostgresResult = await _client.execute_async(
		"SELECT pg_notify($1, $2)",
		[channel, JSON.stringify(payload)]
	).completed
	return res.ok


func get_pool_metrics() -> Dictionary:
	return _client.get_pool_status()


func _on_pg_notification(channel: String, payload: String, _pid: int) -> void:
	var parsed: Variant = JSON.parse_string(payload)
	if parsed is Dictionary:
		cross_server_event.emit(channel, parsed)
	else:
		cross_server_event.emit(channel, {"raw": payload})


func _on_listener_disconnected(reason: String) -> void:
	push_warning("[ServerDB] LISTEN connection dropped (%s). Reconnecting in 3s..." % reason)
	await get_tree().create_timer(3.0).timeout
	if not _database_url.is_empty():
		_listener.start_listening(
			_database_url,
			PackedStringArray(["global_chat", "server_broadcast"]),
			{}
		)
