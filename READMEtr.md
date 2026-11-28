# GodotPostgreSQL

> **Dil / Language:** [English](README.md) | **Türkçe**

**Godot 4 (GDScript)** için **Rust (`gdext` + `tokio-postgres` + `deadpool-postgres` + `rustls`)** ile geliştirilmiş, yüksek performanslı, **sıfır harici bağımlılıklı (zero external runtime dependency)** yerel (native) **PostgreSQL GDExtension** kütüphanesi.

Hem **Windows (x86_64)** hem de **Linux (x86_64)** üzerinde — **Editor**, **Desktop Export** ve **Headless Dedicated Server (`--headless`)** dahil — ek bir `libpq.dll` veya `OpenSSL` kurulumu gerektirmeden tek bir binary dosyasıyla çalışır.

---

## Özellikler

- **Sıfır Harici Bağımlılık (Self-Contained Binary):** `libpq` veya sistem OpenSSL kurulumu gerektirmez. `addons/godot_postgresql/` klasörünü projenize kopyalamanız yeterlidir.
- **GDScript için Tasarlandı:** Godot'nun standart (non-.NET) sürümünde doğrudan GDScript ile çalışır.
- **Non-Blocking Asenkron Sorgular (`await`):** Arka planda çok iş parçacıklı (multi-threaded) **Tokio** runtime üzerinde çalışır; oyun döngüsünü veya headless sunucu tick'ini asla bloklamaz.
- **Senkron Destek:** Sunucu başlangıç migration'ları veya basit script'ler için senkron (`query`, `execute`, `batch_execute`) metotlar da sunar.
- **Bağlantı Havuzu (Connection Pooling):** `deadpool-postgres` ile otomatik bağlantı havuzu, yeniden kullanım ve havuz durum metrikleri (`get_pool_status()`).
- **Otomatik Prepared Statement Önbelleği ve Tip Eşleştirme:** `prepare_cached` sayesinde GDScript `int`, `float`, `String`, `bool`, `Dictionary`, `Array`, `PackedByteArray` değerleri PostgreSQL'in `INT2/4/8`, `FLOAT4/8`, `NUMERIC`, `TEXT`, `BYTEA`, `JSON/JSONB`, `UUID`, `TIMESTAMP/TIMESTAMPTZ`, `DATE`, `TIME`, `ENUM` ve dizi (`TEXT[]`, `INT4[]`, vb.) tiplerine otomatik dönüştürülür. SQL Injection'a karşı `$1, $2, ...` parametre bağlama zorunludur.
- **ACID Transaction (`PostgresTransaction`):** Senkron ve asenkron transaction desteği; `commit()` edilmeden nesne serbest bırakılırsa otomatik `ROLLBACK` güvenlik ağı.
- **Gerçek Zamanlı `LISTEN / NOTIFY` (`PostgresListener`):** Birden fazla headless Godot sunucusu arasında anlık mesajlaşma, sohbet veya önbellek senkronizasyonu.
- **Dahili TLS / SSL (`rustls`):** `disable`, `prefer`, `require` ve `verify-full` (özel CA PEM sertifikası dahil) modları; Supabase, Neon, AWS RDS, Render ve kendi sunucularınızla uyumlu.
- **Godot 4.2+ Uyumlu:** `compatibility_minimum = "4.2"` ile Godot 4.2, 4.3, 4.4, 4.5, 4.6+ sürümlerinde sorunsuz çalışır.

---

## Hızlı Kurulum (Hazır Binary ile)

Derleme yapmanıza gerek yoktur.

### 1. Son Sürümü İndirin ve Projenize Çıkarın

[Releases](https://github.com/mthnzbk/godot-postgresql/releases/latest) sayfasından **`GodotPostgreSQL-vX.Y.Z-addon.zip`** dosyasını indirin ve ZIP içeriğini Godot projenizin kök dizinine çıkarın (veya bu depodaki `addons/godot_postgresql` klasörünü doğrudan kopyalayın):

```text
Projeniz/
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

### 2. Godot'yu Yeniden Başlatın

Godot Editor'ü kapatıp açtığınızda `godot_postgresql.gdextension` otomatik olarak yüklenir ve şu sınıflar GDScript'te hemen kullanılabilir hale gelir:

- `PostgresClient` (`Node`)
- `PostgresResult` (`RefCounted`)
- `PostgresTask` (`RefCounted`)
- `PostgresTransaction` (`RefCounted`)
- `PostgresListener` (`Node`)

> **Not:** `Project -> Project Settings -> Plugins` sekmesinden `GodotPostgreSQL` eklentisini etkinleştirmek opsiyoneldir; GDExtension sınıfları `.gdextension` dosyası sayesinde eklenti kapalı olsa bile otomatik yüklenir.

---

## 30 Saniyede Kullanım Örneği (GDScript)

```gdscript
extends Node

var db: PostgresClient

func _ready() -> void:
	# 1. PostgresClient düğümünü sahne ağacına ekleyin (async task'lar _process ile işlenir)
	db = PostgresClient.new()
	add_child(db)

	# 2. PostgreSQL'e asenkron bağlanın
	var conn_res: PostgresResult = await db.connect_url_async(
		"postgresql://postgres:sifre@127.0.0.1:5432/oyun_db?sslmode=prefer",
		{
			"max_pool_size": 16,
			"connect_timeout_ms": 5000,
		}
	).completed

	if not conn_res.ok:
		push_error("Bağlantı hatası: " + conn_res.error_message)
		return

	# 3. Parametreli asenkron sorgu (SQL Injection korumalı)
	var res: PostgresResult = await db.query_async(
		"SELECT id, username, coins FROM players WHERE level >= $1 ORDER BY coins DESC LIMIT $2",
		[10, 5]
	).completed

	if res.ok:
		for row: Dictionary in res.rows:
			print("Oyuncu: %s | Altın: %d" % [row["username"], row["coins"]])
	else:
		push_error("SQL Hatası [%s]: %s" % [res.error_code, res.error_message])
```

> **Detaylı Adım Adım Rehber:** PostgreSQL kurulumu, Autoload mimarisi, JSONB/Array kullanımı, ACID transaction, `LISTEN/NOTIFY`, Linux & Windows **Headless Dedicated Server** çalıştırma ve export ayarları için **[docs/TUTORIALtr.md](docs/TUTORIALtr.md)** dosyasını inceleyin.

---

## Güvenlik Uyarısı

PostgreSQL veritabanına **doğrudan bağlantı**, yalnızca güvenilir ortamlarda kullanılmalıdır:

- **Doğru kullanım:** Godot **Headless Dedicated Server**, yerel araçlar, şirket içi uygulamalar, tek oyunculu/LAN sunucuları.
- **Yanlış kullanım:** Oyunculara dağıtılan istemci (client) oyun dosyalarının içine doğrudan veritabanı şifresi gömmek. İstemciler mutlaka kendi sunucunuz (Godot Dedicated Server veya bir HTTP/WebSocket API) üzerinden veritabanına erişmelidir.

---

## API Özeti

### `PostgresClient` (extends `Node`)

| Metot | Açıklama |
|---|---|
| `connect_url(url, options)` | URL ile senkron bağlanır ve havuzu kurar (`SELECT 1` ile doğrular). Seçenek yoksa `{}` geçin. |
| `connect_params(host, port, dbname, user, password, options)` | Ayrı parametrelerle senkron bağlanır. |
| `connect_url_async(url, options)` | Ana iş parçacığını bloklamadan asenkron bağlanır. |
| `disconnect_pool() -> void` | Bağlantı havuzunu güvenli biçimde kapatır. |
| `is_connected_pool() -> bool` | Havuzun aktif olup olmadığını döndürür. |
| `get_pool_status() -> Dictionary` | `connected`, `size`, `available`, `waiting`, `max_size` metriklerini döndürür. |
| `ping() / ping_async()` | Sunucu bağlantısını `SELECT 1` ile test eder. |
| `query(sql, params) -> PostgresResult` | Senkron `SELECT` / `RETURNING` sorgusu (parametre yoksa `[]`). |
| `query_async(sql, params) -> PostgresTask` | Asenkron `SELECT` / `RETURNING` sorgusu (`await task.completed`). |
| `query_one(sql, params) -> PostgresResult` | Senkron tek satır sorgusu (en fazla 1 satır). |
| `query_one_async(sql, params) -> PostgresTask` | Asenkron tek satır sorgusu. |
| `execute(sql, params) -> PostgresResult` | Senkron `INSERT/UPDATE/DELETE` (etkilenen satır sayısı `affected_rows`). |
| `execute_async(sql, params) -> PostgresTask` | Asenkron `INSERT/UPDATE/DELETE`. |
| `batch_execute(sql) / batch_execute_async(sql)` | Noktalı virgülle ayrılmış çoklu SQL çalıştırır (migration için ideal). |
| `begin_transaction() -> PostgresTransaction` | Yeni bir ACID transaction başlatır (`BEGIN`). |
| `poll() -> void` | Tamamlanan async görevlerin sinyallerini tetikler (`_process` otomatik çağırır). |

**Sinyaller:** `connected()`, `disconnected()`, `query_error(error_message: String, error_code: String)`

**Bağlantı Seçenekleri (`options: Dictionary`):**
- `max_pool_size` (`int`, varsayılan `16`, aralık `1..1024`)
- `connect_timeout_ms` (`int`, varsayılan `5000`)
- `wait_timeout_ms` (`int`, varsayılan `10000`)
- `ssl_mode` (`String`: `"disable"`, `"prefer"`, `"require"`, `"verify-full"`)
- `ssl_root_cert` (`String`: özel CA sertifikası `.pem` dosya yolu)
- `application_name` (`String`: PostgreSQL `pg_stat_activity` içinde görünecek ad)

### `PostgresResult` (extends `RefCounted`)

- **Özellikler:** `ok: bool`, `rows: Array`, `columns: PackedStringArray`, `affected_rows: int`, `error_message: String`, `error_code: String` (PostgreSQL SQLSTATE örn. `"23505"`), `error_detail: String`
- **Metotlar:** `is_ok()`, `is_empty()`, `row_count()`, `first() -> Variant`, `scalar() -> Variant`, `to_dict() -> Dictionary`

### `PostgresTask` (extends `RefCounted`)

- **Sinyal:** `completed(result: PostgresResult)`
- **Metotlar:** `is_done() -> bool`, `get_result() -> PostgresResult`, `wait() -> PostgresResult`

### `PostgresTransaction` (extends `RefCounted`)

- **Metotlar:** `is_active()`, `get_error()`, `query()`, `execute()`, `commit()`, `rollback()`, `query_async()`, `execute_async()`, `commit_async()`, `rollback_async()`
- **Güvenlik:** Transaction `commit()` edilmeden nesne kapsam dışına çıkarsa otomatik olarak `ROLLBACK` yapılır.

### `PostgresListener` (extends `Node`)

- **Metotlar:** `start_listening(url, channels, options)`, `listen(channel)`, `unlisten(channel)`, `stop_listening()`, `is_listening()`, `poll()`
- **Sinyaller:** `notification_received(channel: String, payload: String, process_id: int)`, `disconnected(reason: String)`

---

## Tip Eşleştirme Tablosu (PostgreSQL ↔ GDScript)

| PostgreSQL Tipi | GDScript Tipi |
|---|---|
| `NULL` | `null` |
| `BOOLEAN` | `bool` |
| `SMALLINT` (`INT2`), `INTEGER` (`INT4`), `BIGINT` (`INT8`), `OID` | `int` |
| `REAL` (`FLOAT4`), `DOUBLE PRECISION` (`FLOAT8`), `NUMERIC` / `DECIMAL` | `float` |
| `TEXT`, `VARCHAR`, `CHAR`, `UUID`, `ENUM` | `String` |
| `BYTEA` | `PackedByteArray` |
| `JSON`, `JSONB` | `Dictionary` / `Array` / temel tipler |
| `TIMESTAMP`, `TIMESTAMPTZ`, `DATE`, `TIME` | ISO-8601 `String` (girişte Unix `int` de kabul edilir) |
| `BOOL[]`, `INT2/4/8[]`, `FLOAT4/8[]`, `TEXT[]`, `UUID[]` | `Array` |

---

## Kaynak Koddan Derleme (Geliştiriciler İçin)

Hazır binary dosyaları zaten depoda mevcuttur. Kütüphaneyi kendiniz derlemek isterseniz Rust `stable` kurulu olmalıdır:

```bash
# Linux x86_64 için
./scripts/build_linux.sh

# Windows x86_64 için (Linux'tan cross-compile veya Windows'ta native)
./scripts/build_windows.sh

# Her ikisi birden
./scripts/build_all.sh
```

Ayrıca `.github/workflows/build.yml` GitHub Actions iş akışı, her push veya tag için hem Linux hem Windows (MSVC) binary'lerini otomatik derleyip `GodotPostgreSQL-addon.zip` olarak paketler.

---

## Lisans

Bu proje [MIT Lisansı](LICENSE) altında dağıtılmaktadır.
