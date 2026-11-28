extends Node
## Interactive & automated demonstration of GodotPostgreSQL (GDExtension).
##
## Before running, set the `DATABASE_URL` environment variable or edit `DEFAULT_URL`:
##   export DATABASE_URL="postgresql://postgres:postgres@127.0.0.1:5432/postgres"
##
## Run in Godot Editor (F5) or headless:
##   godot --headless --path .

const DEFAULT_URL := "postgresql://postgres:postgres@127.0.0.1:5432/postgres?sslmode=prefer"

var db: PostgresClient
var listener: PostgresListener


func _ready() -> void:
	var url := OS.get_environment("DATABASE_URL")
	if url.is_empty():
		url = DEFAULT_URL

	# 1. Create and add PostgresClient to the SceneTree (so _process polls async tasks automatically)
	db = PostgresClient.new()
	db.name = "PostgresClient"
	add_child(db)

	db.query_error.connect(func(msg: String, code: String) -> void:
		push_error("[PostgresClient] Query error (%s): %s" % [code, msg])
	)

	print("=== GodotPostgreSQL Demo ===")
	print("Connecting to PostgreSQL...")

	# 2. Async connection with pool options
	var connect_res: PostgresResult = await db.connect_url_async(url, {
		"max_pool_size": 16,
		"connect_timeout_ms": 5000,
		"wait_timeout_ms": 10000,
		"application_name": "godot_demo",
	}).completed

	if not connect_res.ok:
		push_error("Connection failed: %s" % connect_res.error_message)
		if DisplayServer.get_name() == "headless":
			get_tree().quit(1)
		return

	print("Connected! Pool status: ", db.get_pool_status())

	# 3. Create sample table (batch_execute_async)
	var schema_res: PostgresResult = await db.batch_execute_async("""
		CREATE TABLE IF NOT EXISTS demo_players (
			id SERIAL PRIMARY KEY,
			username TEXT UNIQUE NOT NULL,
			level INTEGER NOT NULL DEFAULT 1,
			coins BIGINT NOT NULL DEFAULT 0,
			inventory JSONB NOT NULL DEFAULT '{}'::jsonb,
			tags TEXT[] NOT NULL DEFAULT '{}',
			created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
		);
	""").completed
	assert(schema_res.ok, schema_res.error_message)

	# 4. Parameterized INSERT / UPSERT with JSONB and Array parameters
	var upsert_res: PostgresResult = await db.query_one_async("""
		INSERT INTO demo_players (username, level, coins, inventory, tags)
		VALUES ($1, $2, $3, $4, $5)
		ON CONFLICT (username) DO UPDATE
		SET level = EXCLUDED.level,
			coins = EXCLUDED.coins,
			inventory = EXCLUDED.inventory,
			tags = EXCLUDED.tags
		RETURNING id, username, level, coins, inventory, tags, created_at
	""", [
		"hero_metehan",
		12,
		5000,
		{"weapon": "dragon_sword", "potions": 3},
		["vip", "beta_tester"],
	]).completed

	if upsert_res.ok:
		var player: Dictionary = upsert_res.first()
		print("Upserted player: ", player)
		print("  Weapon from JSONB: ", player["inventory"]["weapon"])
		print("  Tags from TEXT[]:  ", player["tags"])

	# 5. ACID Transaction example (safe coin transfer)
	var tx: PostgresTransaction = db.begin_transaction()
	if tx.is_active():
		var r1: PostgresResult = await tx.execute_async(
			"UPDATE demo_players SET coins = coins + $1 WHERE username = $2",
			[250, "hero_metehan"]
		).completed
		if r1.ok:
			var commit_res: PostgresResult = await tx.commit_async().completed
			print("Transaction committed: ", commit_res.ok)
		else:
			await tx.rollback_async().completed
			push_error("Transaction rolled back: %s" % r1.error_message)
	else:
		push_error("Failed to start transaction: %s" % tx.get_error())

	# 6. Scalar query example (SELECT COUNT(*))
	var count_res: PostgresResult = await db.query_one_async(
		"SELECT COUNT(*) AS total FROM demo_players",
		[]
	).completed
	if count_res.ok:
		print("Total players: ", count_res.scalar())

	# 7. Real-time LISTEN / NOTIFY example
	listener = PostgresListener.new()
	add_child(listener)
	listener.notification_received.connect(func(channel: String, payload: String, pid: int) -> void:
		print("[NOTIFY] channel=%s pid=%d payload=%s" % [channel, pid, payload])
	)

	var listen_res := listener.start_listening(url, PackedStringArray(["game_events"]), {})
	if listen_res.ok:
		await db.execute_async(
			"SELECT pg_notify($1, $2)",
			["game_events", JSON.stringify({"event": "player_joined", "user": "hero_metehan"})]
		).completed
		await get_tree().create_timer(0.2).timeout
		listener.stop_listening()

	print("=== Demo Completed Successfully ===")
	db.disconnect_pool()

	if DisplayServer.get_name() == "headless":
		get_tree().quit(0)
