# GodotPostgreSQL

> **Language:** **English** | [Türkçe](READMEtr.md)

A high-performance, **zero-external-dependency** native **PostgreSQL GDExtension** for **Godot 4 (GDScript)** built in **Rust** (`gdext` + `tokio-postgres` + `deadpool-postgres` + `rustls`).

Works out of the box on both **Windows (`x86_64`)** and **Linux (`x86_64`)** — including the **Godot Editor**, **Desktop Exports**, and **Headless Dedicated Servers (`--headless`)** — as a single self-contained binary with **no `libpq.dll` or system OpenSSL required**.

---

## Features

- **Zero External Runtime Dependencies:** Pure Rust networking & TLS (`rustls` + `ring`). No `libpq`, no OpenSSL, and no VC++ Redistributable required — just copy `addons/godot_postgresql/` into your project.
- **Built for GDScript:** Works directly with the standard (non-.NET) Godot 4 build from GDScript.
- **Non-Blocking Async Queries (`await`):** Runs on a multi-threaded **Tokio** background runtime; never stalls the Godot main thread or headless server tick loop.
- **Synchronous API Included:** Blocking `query`, `execute`, and `batch_execute` methods are also available for startup schema migrations and CLI scripts.
- **Connection Pooling (`deadpool-postgres`):** Automatic connection reuse, timeouts, and live diagnostics via `get_pool_status()`.
- **Prepared Statement Caching & Automatic Type Mapping:** Uses `prepare_cached` to automatically adapt GDScript `int`, `float`, `String`, `bool`, `Dictionary`, `Array`, and `PackedByteArray` parameters to exact PostgreSQL column types (`INT2/4/8`, `FLOAT4/8`, `NUMERIC`, `TEXT`, `BYTEA`, `JSON/JSONB`, `UUID`, `TIMESTAMP/TIMESTAMPTZ`, `DATE`, `TIME`, `ENUM`, and arrays like `TEXT[]`, `INT4[]`). Uses `$1, $2, ...` placeholders to prevent SQL injection.
- **ACID Transactions (`PostgresTransaction`):** Both sync and async transaction operations with an automatic `ROLLBACK` safety net if dropped without committing.
- **Real-Time `LISTEN / NOTIFY` (`PostgresListener`):** Cross-server pub/sub messaging, chat, matchmaking events, and cache invalidation across multiple headless Godot servers.
- **Built-in TLS / SSL (`rustls`):** Supports `disable`, `prefer`, `require`, and `verify-full` (including custom PEM root CA certificates) for Supabase, Neon, AWS RDS, Render, and self-hosted PostgreSQL servers.
- **Godot 4.2+ Compatible:** Built against `api-4-2` (`compatibility_minimum = "4.2"`), compatible with Godot 4.2, 4.3, 4.4, 4.5, 4.6+.

---

## Quick Installation (Prebuilt Binary)

No compilation is required.

### 1. Download the Latest Release

Download **`GodotPostgreSQL-vX.Y.Z-addon.zip`** from the [Releases](https://github.com/mthnzbk/godot-postgresql/releases/latest) page and extract it into your Godot project root (or copy `addons/godot_postgresql/` directly from this repository):

```text
YourProject/
├── project.godot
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

### 2. Restart Godot

Reopen your project in Godot 4. The `.gdextension` file loads automatically and exposes these classes directly to GDScript:

- `PostgresClient` (`Node`)
- `PostgresResult` (`RefCounted`)
- `PostgresTask` (`RefCounted`)
- `PostgresTransaction` (`RefCounted`)
- `PostgresListener` (`Node`)

> **Note:** Enabling `GodotPostgreSQL` under `Project -> Project Settings -> Plugins` is optional; GDExtension classes are registered automatically via `godot_postgresql.gdextension`.

---

## 30-Second Example (GDScript)

```gdscript
extends Node

var db: PostgresClient

func _ready() -> void:
	# 1. Add PostgresClient to the SceneTree so _process() polls async tasks automatically
	db = PostgresClient.new()
	add_child(db)

	# 2. Connect asynchronously with a connection pool
	var conn_res: PostgresResult = await db.connect_url_async(
		"postgresql://postgres:password@127.0.0.1:5432/gamedb?sslmode=prefer",
		{
			"max_pool_size": 16,
			"connect_timeout_ms": 5000,
		}
	).completed

	if not conn_res.ok:
		push_error("Connection failed: " + conn_res.error_message)
		return

	# 3. Run a parameterized async query (SQL-injection safe)
	var res: PostgresResult = await db.query_async(
		"SELECT id, username, coins FROM players WHERE level >= $1 ORDER BY coins DESC LIMIT $2",
		[10, 5]
	).completed

	if res.ok:
		for row: Dictionary in res.rows:
			print("Player: %s | Coins: %d" % [row["username"], row["coins"]])
	else:
		push_error("SQL Error [%s]: %s" % [res.error_code, res.error_message])
```

> **Step-by-Step Guide:** For local PostgreSQL setup, Autoload architecture, JSONB & Arrays, SQLSTATE error handling, ACID transactions, `LISTEN / NOTIFY`, cloud SSL/TLS, and **Linux / Windows Headless Dedicated Server** deployment, see **[docs/TUTORIAL.md](docs/TUTORIAL.md)**.

---

## Security Notice

Direct PostgreSQL connections should **only** be used in trusted environments:

- **Recommended:** Godot **Headless Dedicated Servers**, internal tools, desktop apps, and local/LAN servers.
- **Avoid:** Embedding database credentials directly inside distributed game client builds. Game clients should always talk to your authoritative server (a Godot Dedicated Server or a backend API) instead of connecting directly to PostgreSQL.

---

## API Overview

### `PostgresClient` (extends `Node`)

| Method | Description |
|---|---|
| `connect_url(url, options) -> PostgresResult` | Connects synchronously using a PostgreSQL URL and verifies with `SELECT 1`. Pass `{}` for default options. |
| `connect_params(host, port, dbname, user, password, options) -> PostgresResult` | Connects synchronously using individual connection parameters. |
| `connect_url_async(url, options) -> PostgresTask` | Connects asynchronously without blocking the main thread. |
| `disconnect_pool() -> void` | Closes the connection pool and releases all pooled connections. |
| `is_connected_pool() -> bool` | Returns `true` if a connection pool is active. |
| `get_pool_status() -> Dictionary` | Returns `{ connected, size, available, waiting, max_size }`. |
| `ping() / ping_async()` | Verifies connectivity with `SELECT 1`. |
| `query(sql, params) -> PostgresResult` | Synchronous `SELECT` / `RETURNING` query (pass `[]` if no parameters). |
| `query_async(sql, params) -> PostgresTask` | Non-blocking `SELECT` / `RETURNING` query (`await task.completed`). |
| `query_one(sql, params) -> PostgresResult` | Synchronous single-row query (returns at most 1 row). |
| `query_one_async(sql, params) -> PostgresTask` | Asynchronous single-row query. |
| `execute(sql, params) -> PostgresResult` | Synchronous `INSERT/UPDATE/DELETE` (row count in `affected_rows`). |
| `execute_async(sql, params) -> PostgresTask` | Asynchronous `INSERT/UPDATE/DELETE`. |
| `batch_execute(sql) / batch_execute_async(sql)` | Executes semicolon-separated SQL statements (ideal for schema migrations). |
| `begin_transaction() -> PostgresTransaction` | Starts an ACID transaction (`BEGIN`) on a dedicated pooled connection. |
| `poll() -> void` | Dispatches completed async task signals on the main thread (called automatically in `_process`). |

**Signals:** `connected()`, `disconnected()`, `query_error(error_message: String, error_code: String)`

**Connection `options` Dictionary Keys:**
- `max_pool_size` (`int`, default `16`, range `1..1024`)
- `connect_timeout_ms` (`int`, default `5000`)
- `wait_timeout_ms` (`int`, default `10000`)
- `ssl_mode` (`String`: `"disable"`, `"prefer"`, `"require"`, `"verify-full"`)
- `ssl_root_cert` (`String`: path to a custom PEM root CA certificate)
- `application_name` (`String`: name shown in PostgreSQL `pg_stat_activity`)

### `PostgresResult` (extends `RefCounted`)

- **Properties:** `ok: bool`, `rows: Array`, `columns: PackedStringArray`, `affected_rows: int`, `error_message: String`, `error_code: String` (PostgreSQL SQLSTATE, e.g. `"23505"`), `error_detail: String`
- **Methods:** `is_ok()`, `is_empty()`, `row_count()`, `first() -> Variant`, `scalar() -> Variant`, `to_dict() -> Dictionary`

### `PostgresTask` (extends `RefCounted`)

- **Signal:** `completed(result: PostgresResult)`
- **Methods:** `is_done() -> bool`, `get_result() -> PostgresResult`, `wait() -> PostgresResult`

### `PostgresTransaction` (extends `RefCounted`)

- **Methods:** `is_active()`, `get_error()`, `query()`, `execute()`, `commit()`, `rollback()`, `query_async()`, `execute_async()`, `commit_async()`, `rollback_async()`
- **Safety:** Uncommitted transactions are automatically rolled back when dropped.

### `PostgresListener` (extends `Node`)

- **Methods:** `start_listening(url, channels, options)`, `listen(channel)`, `unlisten(channel)`, `stop_listening()`, `is_listening()`, `poll()`
- **Signals:** `notification_received(channel: String, payload: String, process_id: int)`, `disconnected(reason: String)`

---

## Type Mapping (PostgreSQL ↔ GDScript)

| PostgreSQL Type | GDScript Type |
|---|---|
| `NULL` | `null` |
| `BOOLEAN` | `bool` |
| `SMALLINT` (`INT2`), `INTEGER` (`INT4`), `BIGINT` (`INT8`), `OID` | `int` |
| `REAL` (`FLOAT4`), `DOUBLE PRECISION` (`FLOAT8`), `NUMERIC` / `DECIMAL` | `float` |
| `TEXT`, `VARCHAR`, `CHAR`, `UUID`, `ENUM` | `String` |
| `BYTEA` | `PackedByteArray` |
| `JSON`, `JSONB` | `Dictionary` / `Array` / primitives |
| `TIMESTAMP`, `TIMESTAMPTZ`, `DATE`, `TIME` | ISO-8601 `String` (Unix `int` also accepted on input) |
| `BOOL[]`, `INT2/4/8[]`, `FLOAT4/8[]`, `TEXT[]`, `UUID[]` | `Array` |

---

## Building from Source (For Contributors)

Prebuilt binaries are included in the repository and GitHub Releases. To build from source, install Rust `stable`:

```bash
# Linux x86_64
./scripts/build_linux.sh

# Windows x86_64
./scripts/build_windows.sh

# Both Linux & Windows
./scripts/build_all.sh
```

The GitHub Actions workflow in `.github/workflows/build.yml` automatically compiles both Linux (`ubuntu-22.04`) and Windows (`windows-latest` MSVC) binaries and publishes ready-to-install releases on version tags (`v*`).

---

## License

This project is licensed under the [MIT License](LICENSE).
