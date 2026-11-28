# GodotPostgreSQL Detaylı Kurulum ve Kullanım Rehberi (Tutorial)

> **Dil / Language:** [English](TUTORIAL.md) | **Türkçe**

Bu rehber, **GodotPostgreSQL** GDExtension eklentisini hazır binary dosyalarıyla projenize nasıl kuracağınızı, GDScript üzerinden tüm özelliklerini nasıl kullanacağınızı ve **Windows / Linux Headless Dedicated Server** ortamında üretime nasıl alacağınızı adım adım anlatır.

---

## İçindekiler

1. [Gereksinimler](#1-gereksinimler)
2. [Hazır Binary ile Kurulum](#2-hazır-binary-ile-kurulum)
3. [PostgreSQL Veritabanı Hazırlama (Lokal Test)](#3-postgresql-veritabanı-hazırlama-lokal-test)
4. [Autoload (Singleton) ile Global Veritabanı Yöneticisi](#4-autoload-singleton-ile-global-veritabanı-yöneticisi)
5. [Asenkron (`await`) ve Senkron Sorgular](#5-asenkron-await-ve-senkron-sorgular)
6. [Parametreli Sorgular ve SQL Injection Koruması](#6-parametreli-sorgular-ve-sql-injection-koruması)
7. [JSONB, Array, UUID, Bytea ve Tarih Tipleri](#7-jsonb-array-uuid-bytea-ve-tarih-tipleri)
8. [Hata Yönetimi ve PostgreSQL SQLSTATE Kodları](#8-hata-yönetimi-ve-postgresql-sqlstate-kodları)
9. [ACID Transaction Kullanımı (Altın / Envanter Transferi)](#9-acid-transaction-kullanımı-altın--envanter-transferi)
10. [Gerçek Zamanlı `LISTEN / NOTIFY` (Çoklu Sunucu İletişimi)](#10-gerçek-zamanlı-listen--notify-çoklu-sunucu-i̇letişimi)
11. [SSL / TLS Bağlantı Ayarları (Bulut Veritabanları: Supabase, Neon, RDS)](#11-ssl--tls-bağlantı-ayarları-bulut-veritabanları-supabase-neon-rds)
12. [Linux ve Windows Headless Dedicated Server Kurulumu](#12-linux-ve-windows-headless-dedicated-server-kurulumu)
13. [Export (Dışa Aktarma) Ayarları](#13-export-dışa-aktarma-ayarları)
14. [Performans İpuçları ve En İyi Uygulamalar](#14-performans-i̇puçları-ve-en-i̇yi-uygulamalar)
15. [Sık Karşılaşılan Sorunlar (Troubleshooting)](#15-sık-karşılaşılan-sorunlar-troubleshooting)

---

## 1. Gereksinimler

- **Godot 4.2 veya üzeri** (4.2, 4.3, 4.4, 4.5, 4.6+ — standart GDScript sürümü yeterlidir, .NET gerekmez).
- **İşletim Sistemi:** Windows 64-bit (`x86_64`) veya Linux 64-bit (`x86_64`).
- **PostgreSQL 12+** (yerel kurulum, Docker veya Supabase / Neon / AWS RDS gibi yönetilen bir servis).
- Harici bir `libpq.dll`, `libpq.so` veya OpenSSL kurulumu **gerekmez**.

---

## 2. Hazır Binary ile Kurulum

### Adım 1: Addon klasörünü projenize kopyalayın

Depodaki (veya Release ZIP dosyasındaki) `addons/godot_postgresql` klasörünü projenizin kök dizinindeki `addons/` klasörünün içine kopyalayın:

```text
OyunProjem/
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

### Adım 2: Godot Editor'ü yeniden başlatın

1. Godot Editor'ü kapatın ve projenizi tekrar açın.
2. Herhangi bir `.gd` dosyasında `PostgresClient` yazmaya başladığınızda otomatik tamamlamanın geldiğini göreceksiniz.
3. Hazır demoyu denemek isterseniz bu deponun kendisini doğrudan Godot 4'te açabilir ve `demo/main.tscn` sahnesini çalıştırabilirsiniz.

---

## 3. PostgreSQL Veritabanı Hazırlama (Lokal Test)

Lokal test için Docker kullanıyorsanız tek komutla bir PostgreSQL sunucusu başlatabilirsiniz:

```bash
docker run --name godot-pg \
  -e POSTGRES_USER=postgres \
  -e POSTGRES_PASSWORD=postgres \
  -e POSTGRES_DB=gamedb \
  -p 5432:5432 \
  -d postgres:16
```

Bağlantı URL'niz şu olacaktır:

```text
postgresql://postgres:postgres@127.0.0.1:5432/gamedb?sslmode=disable
```

---

## 4. Autoload (Singleton) ile Global Veritabanı Yöneticisi

Gerçek projelerde ve dedicated sunucularda en temiz yöntem `PostgresClient`'ı bir **Autoload** (örneğin `DB`) içinde yönetmektir. Böylece:

- Uygulama boyunca tek bir bağlantı havuzu (connection pool) paylaşılır.
- `PostgresClient` sahne ağacında bulunduğu için `_process()` her karede otomatik olarak çalışır ve tamamlanan `*_async()` görevlerinin `completed` sinyallerini Godot ana iş parçacığında güvenle tetikler.

### `autoload/db.gd` dosyası oluşturun:

```gdscript
extends Node

var client: PostgresClient


func _ready() -> void:
	client = PostgresClient.new()
	client.name = "PostgresClient"
	add_child(client)

	client.query_error.connect(func(msg: String, code: String) -> void:
		push_error("[DB] SQL Hatası [%s]: %s" % [code, msg])
	)


func connect_from_env() -> bool:
	var url := OS.get_environment("DATABASE_URL")
	if url.is_empty():
		push_error("[DB] DATABASE_URL ortam değişkeni tanımlı değil!")
		return false

	var res := client.connect_url(url, {
		"max_pool_size": 32,
		"connect_timeout_ms": 5000,
		"wait_timeout_ms": 10000,
		"application_name": "my_godot_server",
	})
	if not res.ok:
		push_error("[DB] Bağlantı başarısız: %s" % res.error_message)
		return false

	print("[DB] PostgreSQL bağlantısı hazır. Havuz: ", client.get_pool_status())
	return true
```

Sonra **Project -> Project Settings -> Globals -> Autoload** ekranından `autoload/db.gd` dosyasını `DB` adıyla ekleyin.

---

## 5. Asenkron (`await`) ve Senkron Sorgular

### Ne zaman Asenkron (`*_async`) kullanmalı?

**Sunucu çalışırken ve oyun döngüsü içindeyken HER ZAMAN `*_async` kullanın.** Asenkron sorgular Tokio iş parçacıklarında yürütülür; ağ gecikmesi 50 ms olsa bile Godot sunucunuzun 60 FPS / 30 Hz fizik ve ağ tick döngüsü **sıfır takılma** ile devam eder.

```gdscript
func get_top_players() -> Array:
	var res: PostgresResult = await DB.client.query_async(
		"SELECT id, username, score FROM players ORDER BY score DESC LIMIT $1",
		[10]
	).completed

	if not res.ok:
		push_error("Sorgu hatası: " + res.error_message)
		return []

	return res.rows
```

### Ne zaman Senkron (`query`, `execute`, `batch_execute`) kullanmalı?

Sunucu **açılırken** (oyuncu kabul etmeden önce) tablo oluşturma / migration veya tek seferlik CLI script'leri için senkron metotlar pratiktir:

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

### Tek Satır (`query_one_async`) ve Tek Değer (`scalar()`)

```gdscript
# Tek satır çekme (satır yoksa res.first() -> null döner)
var res: PostgresResult = await DB.client.query_one_async(
	"SELECT id, username, score FROM players WHERE id = $1",
	[player_id]
).completed

if res.ok and not res.is_empty():
	var player: Dictionary = res.first()
	print(player["username"])

# Tek değer (COUNT, SUM, EXISTS gibi sorgular için)
var count_res: PostgresResult = await DB.client.query_one_async(
	"SELECT COUNT(*) FROM players",
	[]
).completed
if count_res.ok:
	var total: int = count_res.scalar()
	print("Toplam oyuncu: ", total)
```

---

## 6. Parametreli Sorgular ve SQL Injection Koruması

Kullanıcı girdilerini **ASLA** string birleştirme (`"WHERE name = '" + name + "'"`) ile SQL'e eklemeyin. Her zaman PostgreSQL'in `$1, $2, $3...` yer tutucularını ve ikinci parametre olarak bir GDScript `Array`'i kullanın:

```gdscript
# GÜVENLİ (Önerilen)
var res: PostgresResult = await DB.client.query_one_async(
	"INSERT INTO players (username, score) VALUES ($1, $2) RETURNING id",
	[username, initial_score]
).completed
```

Kütüphane, sorguyu `prepare_cached` ile önbelleğe alır ve PostgreSQL'in beklediği parametre tiplerine göre GDScript değerlerini otomatik dönüştürür.

---

## 7. JSONB, Array, UUID, Bytea ve Tarih Tipleri

Godot'daki yerleşik veri yapıları PostgreSQL tipleriyle doğrudan eşleşir:

```gdscript
# JSONB + TEXT[] + BYTEA + TIMESTAMPTZ örneği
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
	"ahmet",
	inventory,        # Dictionary -> JSONB
	roles,            # Array      -> TEXT[]
	avatar_bytes,     # PackedByteArray -> BYTEA
	Time.get_datetime_string_from_system(true, true) + "Z", # ISO-8601 -> TIMESTAMPTZ
]).completed

if res.ok:
	var row: Dictionary = res.first()
	# JSONB otomatik olarak GDScript Dictionary olarak geri döner!
	print("Kuşanılan eşya: ", row["inventory"]["equipped"])
	# TEXT[] otomatik olarak GDScript Array olarak geri döner!
	print("Roller: ", row["roles"])
	# BYTEA otomatik olarak PackedByteArray olarak geri döner!
	print("Avatar boyutu: ", (row["avatar"] as PackedByteArray).size())
```

`NULL` göndermek için diziye doğrudan `null` koyabilirsiniz:

```gdscript
await DB.client.execute_async(
	"UPDATE players SET guild_id = $1 WHERE id = $2",
	[null, player_id]
).completed
```

---

## 8. Hata Yönetimi ve PostgreSQL SQLSTATE Kodları

Her `PostgresResult` nesnesi hem okunabilir hata mesajını hem de PostgreSQL'in standart **SQLSTATE** kodunu taşır. Örneğin `UNIQUE` kısıtı ihlalinde (`23505`) kullanıcıya özel bir mesaj gösterebilirsiniz:

```gdscript
var res: PostgresResult = await DB.client.execute_async(
	"INSERT INTO players (username) VALUES ($1)",
	[requested_name]
).completed

if not res.ok:
	match res.error_code:
		"23505": # unique_violation
			print("Bu kullanıcı adı zaten alınmış!")
		"23503": # foreign_key_violation
			print("Geçersiz referans kaydı!")
		"22P02": # invalid_text_representation
			print("Geçersiz veri formatı!")
		_:
			push_error("Beklenmeyen DB hatası [%s]: %s (%s)" % [
				res.error_code, res.error_message, res.error_detail
			])
```

---

## 9. ACID Transaction Kullanımı (Altın / Envanter Transferi)

Bir işlemin ya hep birlikte başarılı olması ya da tamamen geri alınması gerektiğinde `PostgresTransaction` kullanın:

```gdscript
func transfer_gold(sender_id: int, receiver_id: int, amount: int) -> bool:
	if amount <= 0:
		return false

	var tx: PostgresTransaction = DB.client.begin_transaction()
	if not tx.is_active():
		push_error("Transaction başlatılamadı: " + tx.get_error())
		return false

	# 1. Gönderenin bakiyesini atomik olarak kontrol edip düş
	var debit: PostgresResult = await tx.query_one_async(
		"UPDATE players SET coins = coins - $1 WHERE id = $2 AND coins >= $1 RETURNING coins",
		[amount, sender_id]
	).completed

	if not debit.ok or debit.is_empty():
		await tx.rollback_async().completed
		return false

	# 2. Alıcının bakiyesini artır
	var credit: PostgresResult = await tx.execute_async(
		"UPDATE players SET coins = coins + $1 WHERE id = $2",
		[amount, receiver_id]
	).completed

	if not credit.ok or credit.affected_rows != 1:
		await tx.rollback_async().completed
		return false

	# 3. Onayla (COMMIT)
	var commit_res: PostgresResult = await tx.commit_async().completed
	return commit_res.ok
```

> **Güvenlik Ağı:** Kodunuzda bir erken `return` unutulur ve `tx` nesnesi `commit()` çağrılmadan bellekten silinirse, arka plandaki Rust worker'ı bağlantıyı havuza iade etmeden önce otomatik olarak `ROLLBACK` çalıştırır.

---

## 10. Gerçek Zamanlı `LISTEN / NOTIFY` (Çoklu Sunucu İletişimi)

Birden fazla Godot headless sunucusu çalıştırıyorsanız (örneğin 4 ayrı bölge sunucusu), Redis kurmadan doğrudan PostgreSQL `LISTEN / NOTIFY` ile sunucular arası anlık mesajlaşma yapabilirsiniz:

```gdscript
var listener: PostgresListener

func setup_pubsub(db_url: String) -> void:
	listener = PostgresListener.new()
	add_child(listener)

	listener.notification_received.connect(func(channel: String, payload: String, pid: int) -> void:
		var data = JSON.parse_string(payload)
		print("[%s] Yeni bildirim (PID %d): %s" % [channel, pid, data])
	)

	listener.disconnected.connect(func(reason: String) -> void:
		push_warning("Listener bağlantısı koptu: " + reason)
		# Burada yeniden bağlanma zamanlayıcısı koyabilirsiniz
	)

	var res := listener.start_listening(db_url, PackedStringArray(["global_chat", "matchmaking"]), {})
	if not res.ok:
		push_error("LISTEN başlatılamadı: " + res.error_message)

# Başka bir sunucudan veya istemciden mesaj göndermek:
func send_global_announcement(message: String) -> void:
	var payload := JSON.stringify({"type": "announcement", "text": message})
	await DB.client.execute_async(
		"SELECT pg_notify($1, $2)",
		["global_chat", payload]
	).completed
```

---

## 11. SSL / TLS Bağlantı Ayarları (Bulut Veritabanları: Supabase, Neon, RDS)

Kütüphane saf Rust **`rustls`** ile gelir; sistem OpenSSL sürümünden bağımsız olarak tüm bulut PostgreSQL sağlayıcılarıyla çalışır.

| `ssl_mode` | Davranış | Ne zaman kullanılır? |
|---|---|---|
| `"disable"` | Şifresiz düz TCP | Sadece `127.0.0.1` / lokal Docker geliştirme ortamı |
| `"prefer"` | Sunucu destekliyorsa TLS, değilse düz TCP | Varsayılan güvenli mod |
| `"require"` | Zorunlu TLS şifrelemesi (self-signed sertifikaları kabul eder) | Çoğu VPS / özel PostgreSQL sunucusu |
| `"verify-full"` | Zorunlu TLS + kök CA ve alan adı doğrulaması | Üretim ortamı, Neon, Supabase, AWS RDS |

### Örnek 1: Neon / Supabase / Render bağlantısı

```gdscript
var res: PostgresResult = await DB.client.connect_url_async(
	"postgresql://user:pass@ep-cool-host.eu-central-1.aws.neon.tech/neondb?sslmode=verify-full",
	{ "max_pool_size": 16 }
).completed
```

### Örnek 2: Özel CA sertifikası ile AWS RDS / Şirket İçi Sunucu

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

## 12. Linux ve Windows Headless Dedicated Server Kurulumu

`PostgresClient` ve `PostgresListener` yalnızca `Node::_process` kullandığı için **ekran/GPU gerektirmeyen `--headless` sunucu modunda** hiçbir değişiklik yapmadan çalışır.

### Linux Headless Sunucu (Ubuntu / Debian / VPS / Docker)

1. Export aldığınız Linux sunucu binary'si (`server.x86_64`) ile aynı klasörde `libgodot_postgresql.so` dosyasının bulunduğundan emin olun (Godot 4 export işlemi bunu otomatik yapar).
2. Veritabanı URL'sini ortam değişkeniyle (asla kod içine gömmeden!) vererek başlatın:

```bash
export DATABASE_URL="postgresql://gameserver:GUVENLI_SIFRE@db.example.com:5432/gamedb?sslmode=require"
./server.x86_64 --headless
```

#### Örnek `systemd` Servis Dosyası (`/etc/systemd/system/godot-server.service`)

```ini
[Unit]
Description=Godot Dedicated Game Server
After=network.target postgresql.service

[Service]
Type=simple
User=gameserver
WorkingDirectory=/opt/godot-server
Environment="DATABASE_URL=postgresql://gameserver:GUVENLI_SIFRE@127.0.0.1:5432/gamedb?sslmode=prefer"
ExecStart=/opt/godot-server/server.x86_64 --headless
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
```

### Windows Headless Sunucu (PowerShell)

```powershell
$env:DATABASE_URL = "postgresql://gameserver:GUVENLI_SIFRE@127.0.0.1:5432/gamedb?sslmode=prefer"
.\server.exe --headless
```

### Godot Editör Olmadan Demo'yu Headless Test Etme

```bash
# Linux
DATABASE_URL="postgresql://postgres:postgres@127.0.0.1:5432/postgres" \
  godot4 --headless --path /path/to/GodotPostgreSQL

# Windows PowerShell
$env:DATABASE_URL = "postgresql://postgres:postgres@127.0.0.1:5432/postgres"
godot --headless --path C:\path\to\GodotPostgreSQL
```

---

## 13. Export (Dışa Aktarma) Ayarları

Godot 4, `.gdextension` dosyasında listelenen platform binary'lerini export sırasında otomatik olarak çıktı klasörüne dahil eder:

- **Linux x86_64 Export:** `libgodot_postgresql.so` dosyasını otomatik kopyalar.
- **Windows x86_64 Export:** `godot_postgresql.dll` dosyasını otomatik kopyalar.
- **Headless Server Export:** Export penceresinde **Dedicated Server** preset'i veya `Export PCK/ZIP` + Linux/Windows template kullanırken `addons/godot_postgresql/godot_postgresql.gdextension` dosyasının hariç tutulmadığından emin olun.

---

## 14. Performans İpuçları ve En İyi Uygulamalar

1. **Tek bir `PostgresClient` (Autoload) kullanın:** Her sahne veya her oyuncu için yeni `PostgresClient` oluşturmayın. Havuz (`max_pool_size`) zaten eşzamanlı sorguları paylaştırır.
2. **Havuz boyutunu sunucu kapasitesine göre ayarlayın:** Genellikle `max_pool_size = 16` ile `32` arası tek bir Godot sunucusu için fazlasıyla yeterlidir. Çok sayıda Godot sunucu örneği çalıştırıyorsanız PostgreSQL önüne **PgBouncer** koyabilirsiniz.
3. **Ağır toplu yazmalarda Transaction kullanın:** 100 ayrı `INSERT` yerine tek bir `PostgresTransaction` içinde çalıştırmak veya `UNNEST($1::text[], $2::int[])` ile tek sorguda yazmak 10-50x hız kazandırır.
4. **Dönüş değeri gerekmeyen sorgularda `execute_async` kullanın:** `INSERT/UPDATE/DELETE` (ve `RETURNING` olmayan) sorgularda `execute_async`, satır dönüştürme maliyeti olmadan sadece `affected_rows` döndürür.
5. **Sahne ağacı olmadan kullanım:** Eğer `PostgresClient`'ı bir `Node` olarak `SceneTree`'ye eklemeden (ör. `MainLoop` / saf script) kullanırsanız, `*_async` görevlerinin sinyallerini tetiklemek için kendi döngünüzde `db.poll()` çağırmayı unutmayın.

---

## 15. Sık Karşılaşılan Sorunlar (Troubleshooting)

| Sorun | Olası Neden ve Çözüm |
|---|---|
| `Identifier "PostgresClient" not declared` | `addons/godot_postgresql/godot_postgresql.gdextension` dosyası doğru yerde değildir veya Godot Editor yeniden başlatılmamıştır. |
| `Can't open dynamic library` (Linux) | `bin/linux/libgodot_postgresql.so` yolu eksik olabilir veya hedef Linux sisteminde çok eski bir `glibc` vardır (`ldd libgodot_postgresql.so` ile kontrol edin). |
| `await db.query_async(...).completed` hiç bitmiyor | `PostgresClient` düğümü `add_child(db)` ile sahne ağacına eklenmemiş olabilir (eklenmezse `_process()` çalışmaz; ya `add_child(db)` yapın ya da manuel `db.poll()` çağırın). |
| `Parameter count mismatch` | SQL'deki `$1, $2` sayısı ile `params` dizisinin uzunluğu eşleşmiyordur. |
| `Pool connection error: timeout` | PostgreSQL sunucusuna ağ erişimi yoktur, güvenlik duvarı 5432 portunu engelliyordur veya `max_pool_size` dolmuştur (açık unutulmuş `PostgresTransaction` olup olmadığını kontrol edin). |
| `SSL error` / `certificate verify failed` | Self-signed sertifika kullanan sunucularda `ssl_mode: "require"` kullanın veya özel CA dosyasını `ssl_root_cert` ile verin. |
