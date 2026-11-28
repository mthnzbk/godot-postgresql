# GodotPostgreSQL Installation & Usage Tutorial

> **Language:** **English** | [Türkçe](TUTORIALtr.md)

This step-by-step guide walks through installing the prebuilt **GodotPostgreSQL** GDExtension addon, using all of its GDScript features, and deploying it on **Windows & Linux Headless Dedicated Servers**.

---

## Table of Contents

1. [Requirements](#1-requirements)
2. [Installing the Prebuilt Binary](#2-installing-the-prebuilt-binary)
3. [Spinning Up a Local PostgreSQL Database](#3-spinning-up-a-local-postgresql-database)
4. [Global Database Manager (Autoload Singleton)](#4-global-database-manager-autoload-singleton)
5. [Async (`await`) vs Sync Queries](#5-async-await-vs-sync-queries)
6. [Parameterized Queries & SQL Injection Protection](#6-parameterized-queries--sql-injection-protection)
7. [Working with JSONB, Arrays, UUID, BYTEA, and Timestamps](#7-working-with-jsonb-arrays-uuid-bytea-and-timestamps)
8. [Error Handling & PostgreSQL SQLSTATE Codes](#8-error-handling--postgresql-sqlstate-codes)
9. [ACID Transactions (Atomic Transfers)](#9-acid-transactions-atomic-transfers)
10. [Real-Time `LISTEN / NOTIFY` (Cross-Server Pub/Sub)](#10-real-time-listen--notify-cross-server-pubsub)
11. [SSL / TLS Setup (Supabase, Neon, AWS RDS)](#11-ssl--tls-setup-supabase-neon-aws-rds)
12. [Running on Linux & Windows Headless Dedicated Servers](#12-running-on-linux--windows-headless-dedicated-servers)
13. [Export Settings](#13-export-settings)
14. [Performance Tips & Best Practices](#14-performance-tips--best-practices)
15. [Troubleshooting](#15-troubleshooting)

---

## 1. Requirements

- **Godot 4.2 or newer** (4.2, 4.3, 4.4, 4.5, 4.6+ — standard GDScript build; .NET is not required).
- **Platform:** Windows 64-bit (`x86_64`) or Linux 64-bit (`x86_64`).
- **PostgreSQL 12+** (local installation, Docker container, or a managed provider such as Supabase, Neon, AWS RDS, or Render).
- **No external runtime libraries required** (`libpq.dll`, `libpq.so`, and OpenSSL are NOT needed).

---

## 2. Installing the Prebuilt Binary

### Step 1: Extract the addon into your project

Download `GodotPostgreSQL-vX.Y.Z-addon.zip` from [GitHub Releases](https://github.com/mthnzbk/godot-postgresql/releases/latest) and extract it into your Godot project root so that `addons/godot_postgresql/` sits next to `project.godot`:

```text
MyGodotProject/
├── project.godot
├── scenes/
└── addons/
    └── godot_postgresql/
        ├── godot_postgresql.gdextension
        ├── plugin.cfg
        ├── plugin.gd
        └── bin/
            ├── linux/
            │   └── libgodot_postgresql.so
            └── windows/
                └── godot_postgresql.dll
```

### Step 2: Restart the Godot Editor

1. Close and reopen your project in Godot 4.
2. Start typing `PostgresClient` in any GDScript file — autocompletion and documentation will appear automatically.
3. To try the included demo immediately, you can open this repository directly in Godot 4 and run `demo/main.tscn`.

---

## 3. Spinning Up a Local PostgreSQL Database

If you have Docker installed, you can launch a local test PostgreSQL instance with one command:

```bash
docker run --name godot-pg \
  -e POSTGRES_USER=postgres \
  -e POSTGRES_PASSWORD=postgres \
  -e POSTGRES_DB=gamedb \
  -p 5432:5432 \
  -d postgres:16
```

Your local connection URL will be:

```text
postgresql://postgres:postgres@127.0.0.1:5432/gamedb?sslmode=disable
```

---

## 4. Global Database Manager (Autoload Singleton)

For games and dedicated servers, the cleanest architecture is managing a single `PostgresClient` inside an **Autoload** (e.g., `DB`):

- One connection pool is shared across your entire application.
- Because `PostgresClient` lives in the `SceneTree`, its `_process()` method runs every frame automatically and dispatches completed `*_async()` signals safely on the Godot main thread (in both GUI and `--headless` builds).

### Create `autoload/db.gd`:

```gdscript
extends Node

var client: PostgresClient


func _ready() -> void:
	client = PostgresClient.new()
	client.name = "PostgresClient"
	add_child(client)

	client.query_error.connect(func(msg: String, code: String) -> void:
		push_error("[DB] SQL Error [%s]: %s" % [code, msg])
	)


func connect_from_env() -> bool:
	var url := OS.get_environment("DATABASE_URL")
	if url.is_empty():
		push_error("[DB] DATABASE_URL environment variable is not set!")
		return false

	var res := client.connect_url(url, {
		"max_pool_size": 32,
		"connect_timeout_ms": 5000,
		"wait_timeout_ms": 10000,
		"application_name": "my_godot_server",
	})
	if not res.ok:
		push_error("[DB] Connection failed: %s" % res.error_message)
		return false

	print("[DB] PostgreSQL ready. Pool status: ", client.get_pool_status())
	return true
```

Register `autoload/db.gd` under **Project -> Project Settings -> Globals -> Autoload** with the name `DB`.

---

## 5. Async (`await`) vs Sync Queries

### When to use Async (`*_async`)

**Always use `*_async` during gameplay or live dedicated server operation.** Queries execute on the background Tokio worker pool, so even a 50 ms database round-trip causes **zero frame drops or server tick stalls**.

```gdscript
func get_top_players() -> Array:
	var res: PostgresResult = await DB.client.query_async(
		"SELECT id, username, score FROM players ORDER BY score DESC LIMIT $1",
		[10]
	).completed

	if not res.ok:
		push_error("Query failed: " + res.error_message)
		return []

	return res.rows
```

### When to use Sync (`query`, `execute`, `batch_execute`)

Synchronous methods are convenient during **server boot** (before accepting players) for running schema migrations or in standalone CLI scripts:

```gdscript
func run_migrations() -> bool:
	var res := DB.client.batch_execute("""
		CREATE TABLE IF NOT EXISTS players (
			id BIGSERIAL PRIMARY KEY,
			username TEXT UNIQUE NOT NULL,
			score INTEGER NOT NULL DEFAULT 0,
			inventory JSONB NOT NULL DEFAULT '{}'::jsonb,
			created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
		);

		CREATE INDEX IF NOT EXISTS idx_players_score ON players (score DESC);
	""")
	return res.ok
```

### Single Row (`query_one_async`) and Single Value (`scalar()`)

```gdscript
# Fetch at most one row (res.first() returns null if empty)
var res: PostgresResult = await DB.client.query_one_async(
	"SELECT id, username, score FROM players WHERE id = $1",
	[player_id]
).completed

if res.ok and not res.is_empty():
	var player: Dictionary = res.first()
	print(player["username"])

# Fetch a single scalar value (ideal for COUNT, SUM, EXISTS)
var count_res: PostgresResult = await DB.client.query_one_async(
	"SELECT COUNT(*) FROM players",
	[]
).completed
if count_res.ok:
	var total: int = count_res.scalar()
	print("Total players: ", total)
```

---

## 6. Parameterized Queries & SQL Injection Protection

**Never** concatenate user input into SQL strings. Always use PostgreSQL positional placeholders (`$1, $2, $3...`) and pass values in the second `Array` argument:

```gdscript
# SAFE (Always do this)
var res: PostgresResult = await DB.client.query_one_async(
	"INSERT INTO players (username, score) VALUES ($1, $2) RETURNING id",
	[username, initial_score]
).completed
```

The extension prepares and caches each statement with `prepare_cached` and converts every GDScript `Variant` to the exact PostgreSQL type expected by that placeholder.

---

## 7. Working with JSONB, Arrays, UUID, BYTEA, and Timestamps

Native Godot collections map cleanly to rich PostgreSQL column types:

```gdscript
var inventory := {
	"equipped": "iron_sword",
	"slots": [
		{"item": "potion", "qty": 5},
		{"item": "arrow", "qty": 40},
	]
}
var roles := ["player", "guild_leader"]
var avatar_bytes := PackedByteArray([0x89, 0x50, 0x4E, 0x47])

var res: PostgresResult = await DB.client.query_one_async("""
	INSERT INTO players (username, inventory, roles, avatar, last_seen)
	VALUES ($1, $2, $3, $4, $5)
	RETURNING id, inventory, roles, avatar, last_seen
""", [
	"alex",
	inventory,        # Dictionary      -> JSONB
	roles,            # Array           -> TEXT[]
	avatar_bytes,     # PackedByteArray -> BYTEA
	Time.get_datetime_string_from_system(true, true) + "Z", # ISO-8601 -> TIMESTAMPTZ
]).completed

if res.ok:
	var row: Dictionary = res.first()
	# JSONB comes back as a native GDScript Dictionary
	print("Equipped item: ", row["inventory"]["equipped"])
	# TEXT[] comes back as a native GDScript Array
	print("Roles: ", row["roles"])
	# BYTEA comes back as a PackedByteArray
	print("Avatar size: ", (row["avatar"] as PackedByteArray).size())
```

To bind SQL `NULL`, pass `null` directly in the parameter array:

```gdscript
await DB.client.execute_async(
	"UPDATE players SET guild_id = $1 WHERE id = $2",
	[null, player_id]
).completed
```

---

## 8. Error Handling & PostgreSQL SQLSTATE Codes

Every `PostgresResult` carries both a human-readable `error_message` and PostgreSQL's standard 5-character **SQLSTATE** `error_code`:

```gdscript
var res: PostgresResult = await DB.client.execute_async(
	"INSERT INTO players (username) VALUES ($1)",
	[requested_name]
).completed

if not res.ok:
	match res.error_code:
		"23505": # unique_violation
			print("That username is already taken!")
		"23503": # foreign_key_violation
			print("Referenced record does not exist!")
		"22P02": # invalid_text_representation
			print("Invalid input syntax!")
		_:
			push_error("Unexpected DB error [%s]: %s (%s)" % [
				res.error_code, res.error_message, res.error_detail
			])
```

---

## 9. ACID Transactions (Atomic Transfers)

Use `PostgresTransaction` whenever multiple statements must succeed or fail together:

```gdscript
func transfer_gold(sender_id: int, receiver_id: int, amount: int) -> bool:
	if amount <= 0:
		return false

	var tx: PostgresTransaction = DB.client.begin_transaction()
	if not tx.is_active():
		push_error("Could not begin transaction: " + tx.get_error())
		return false

	# 1. Atomically verify balance and debit sender
	var debit: PostgresResult = await tx.query_one_async(
		"UPDATE players SET coins = coins - $1 WHERE id = $2 AND coins >= $1 RETURNING coins",
		[amount, sender_id]
	).completed

	if not debit.ok or debit.is_empty():
		await tx.rollback_async().completed
		return false

	# 2. Credit receiver
	var credit: PostgresResult = await tx.execute_async(
		"UPDATE players SET coins = coins + $1 WHERE id = $2",
		[amount, receiver_id]
	).completed

	if not credit.ok or credit.affected_rows != 1:
		await tx.rollback_async().completed
		return false

	# 3. Commit
	var commit_res: PostgresResult = await tx.commit_async().completed
	return commit_res.ok
```

> **Automatic Rollback Safety Net:** If a `PostgresTransaction` reference is dropped without calling `commit()` / `commit_async()`, the background Rust worker automatically executes `ROLLBACK` before returning the connection to the pool.

---

## 10. Real-Time `LISTEN / NOTIFY` (Cross-Server Pub/Sub)

If you run multiple headless Godot server instances (e.g., regional shards), you can broadcast real-time events across servers using PostgreSQL's built-in `LISTEN / NOTIFY` — no Redis required:

```gdscript
var listener: PostgresListener

func setup_pubsub(db_url: String) -> void:
	listener = PostgresListener.new()
	add_child(listener)

	listener.notification_received.connect(func(channel: String, payload: String, pid: int) -> void:
		var data = JSON.parse_string(payload)
		print("[%s] Notification (PID %d): %s" % [channel, pid, data])
	)

	listener.disconnected.connect(func(reason: String) -> void:
		push_warning("Listener disconnected: " + reason)
		# Schedule reconnect logic here
	)

	var res := listener.start_listening(db_url, PackedStringArray(["global_chat", "matchmaking"]), {})
	if not res.ok:
		push_error("Failed to start LISTEN: " + res.error_message)

# Send a notification from any server instance:
func send_global_announcement(message: String) -> void:
	var payload := JSON.stringify({"type": "announcement", "text": message})
	await DB.client.execute_async(
		"SELECT pg_notify($1, $2)",
		["global_chat", payload]
	).completed
```

---

## 11. SSL / TLS Setup (Supabase, Neon, AWS RDS)

TLS is powered by pure-Rust **`rustls`** with bundled Mozilla root certificates (`webpki-roots`), independent of system OpenSSL versions.

| `ssl_mode` | Behavior | Recommended For |
|---|---|---|
| `"disable"` | Plain unencrypted TCP | `127.0.0.1` / local Docker development only |
| `"prefer"` | Upgrades to TLS if supported, falls back to TCP | Default safe mode |
| `"require"` | Mandatory TLS encryption (allows self-signed certs) | VPS / self-hosted PostgreSQL servers |
| `"verify-full"` | Mandatory TLS + CA & hostname verification | Production cloud DBs (Neon, Supabase, AWS RDS) |

### Example 1: Neon / Supabase / Render

```gdscript
var res: PostgresResult = await DB.client.connect_url_async(
	"postgresql://user:pass@ep-cool-host.eu-central-1.aws.neon.tech/neondb?sslmode=verify-full",
	{ "max_pool_size": 16 }
).completed
```

### Example 2: Custom Root CA Certificate (AWS RDS / Private PKI)

```gdscript
var res: PostgresResult = await DB.client.connect_url_async(
	"postgresql://user:pass@mydb.cluster.rds.amazonaws.com:5432/gamedb",
	{
		"ssl_mode": "verify-full",
		"ssl_root_cert": "/etc/ssl/certs/rds-global-bundle.pem",
	}
).completed
```

---

## 12. Running on Linux & Windows Headless Dedicated Servers

Because `PostgresClient` and `PostgresListener` only depend on `Node::_process`, they work identically in **`--headless`** mode with no display server or GPU.

### Linux Headless Server (Ubuntu / Debian / VPS / Docker)

Pass credentials via environment variables (never hardcode passwords in exported PCKs):

```bash
export DATABASE_URL="postgresql://gameserver:STRONG_PASSWORD@db.example.com:5432/gamedb?sslmode=require"
./server.x86_64 --headless
```

#### Example `systemd` Unit (`/etc/systemd/system/godot-server.service`)

```ini
[Unit]
Description=Godot Dedicated Game Server
After=network.target postgresql.service

[Service]
Type=simple
User=gameserver
WorkingDirectory=/opt/godot-server
Environment="DATABASE_URL=postgresql://gameserver:STRONG_PASSWORD@127.0.0.1:5432/gamedb?sslmode=prefer"
ExecStart=/opt/godot-server/server.x86_64 --headless
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
```

### Windows Headless Server (PowerShell)

```powershell
$env:DATABASE_URL = "postgresql://gameserver:STRONG_PASSWORD@127.0.0.1:5432/gamedb?sslmode=prefer"
.\server.exe --headless
```

### Testing the Included Demo Headlessly

```bash
# Linux
DATABASE_URL="postgresql://postgres:postgres@127.0.0.1:5432/postgres" \
  godot4 --headless --path /path/to/godot-postgresql

# Windows PowerShell
$env:DATABASE_URL = "postgresql://postgres:postgres@127.0.0.1:5432/postgres"
godot --headless --path C:\path\to\godot-postgresql
```

---

## 13. Export Settings

Godot 4 automatically bundles the matching platform binary listed in `godot_postgresql.gdextension`:

- **Linux x86_64 Export:** Automatically includes `libgodot_postgresql.so`.
- **Windows x86_64 Export:** Automatically includes `godot_postgresql.dll`.
- **Dedicated Server Export:** Make sure `addons/godot_postgresql/godot_postgresql.gdextension` is not excluded by custom export filters.

---

## 14. Performance Tips & Best Practices

1. **Share one `PostgresClient` (Autoload):** Do not create a new `PostgresClient` per player or scene. The internal pool (`max_pool_size`) handles concurrent requests efficiently.
2. **Size your pool appropriately:** `max_pool_size = 16..32` is usually plenty for a single Godot server instance. If you run dozens of Godot server replicas, place **PgBouncer** in front of PostgreSQL.
3. **Batch bulk writes:** Wrap bulk writes inside a single `PostgresTransaction` or pass arrays with `UNNEST($1::text[], $2::int[])` for 10–50× higher throughput.
4. **Use `execute_async` when you don't need rows back:** Skips row-to-Dictionary conversion and returns only `affected_rows`.
5. **Using without a SceneTree:** If you instantiate `PostgresClient` outside the `SceneTree` (e.g., custom `MainLoop`), call `db.poll()` periodically in your loop so `*_async` signals are dispatched.

---

## 15. Troubleshooting

| Issue | Likely Cause & Fix |
|---|---|
| `Identifier "PostgresClient" not declared` | Verify `addons/godot_postgresql/godot_postgresql.gdextension` is in the right folder and restart the Godot Editor. |
| `Can't open dynamic library` (Linux) | Check that `libgodot_postgresql.so` is present next to the exported binary and inspect `ldd libgodot_postgresql.so` for glibc compatibility (built on Ubuntu 22.04 / glibc 2.35). |
| `await db.query_async(...).completed` hangs forever | `PostgresClient` was not added to the SceneTree (`add_child(db)`), so `_process()` is not running. Either add it to the tree or call `db.poll()` manually. |
| `Parameter count mismatch` | The number of `$1, $2...` placeholders in the SQL does not match the length of the `params` array. |
| `Pool connection error: timeout` | PostgreSQL is unreachable on port 5432, blocked by a firewall, or all pool slots are held by unclosed `PostgresTransaction` instances. |
| `SSL error` / `certificate verify failed` | Use `ssl_mode: "require"` for self-signed certificates, or pass the CA PEM path via `ssl_root_cert`. |
