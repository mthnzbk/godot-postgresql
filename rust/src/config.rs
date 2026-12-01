use std::fs::File;
use std::io::BufReader;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use deadpool_postgres::{Manager, ManagerConfig, Pool, RecyclingMethod, Runtime, Timeouts};
use godot::builtin::VarDictionary;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio_postgres::Config as PgConfig;
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::runtime::init_crypto;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
    VerifyFull,
}

impl SslMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "disable" => Ok(SslMode::Disable),
            "prefer" => Ok(SslMode::Prefer),
            "require" => Ok(SslMode::Require),
            "verify-ca" | "verify-full" => Ok(SslMode::VerifyFull),
            other => Err(format!(
                "Invalid ssl_mode '{}'. Expected one of: disable, prefer, require, verify-full",
                other
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PoolOptions {
    pub max_pool_size: usize,
    pub connect_timeout_ms: u64,
    pub wait_timeout_ms: u64,
    pub ssl_mode: Option<SslMode>,
    pub ssl_root_cert: Option<String>,
    pub application_name: Option<String>,
}

impl Default for PoolOptions {
    fn default() -> Self {
        Self {
            max_pool_size: 16,
            connect_timeout_ms: 5_000,
            wait_timeout_ms: 10_000,
            ssl_mode: None,
            ssl_root_cert: None,
            application_name: Some("GodotPostgreSQL".to_string()),
        }
    }
}

impl PoolOptions {
    pub fn from_dict(dict: &VarDictionary) -> Result<Self, String> {
        let mut opts = Self::default();

        if let Some(v) = dict.get("max_pool_size") {
            let n = v.try_to::<i64>().map_err(|_| "max_pool_size must be an integer")?;
            if n < 1 || n > 1024 {
                return Err("max_pool_size must be between 1 and 1024".to_string());
            }
            opts.max_pool_size = n as usize;
        }

        if let Some(v) = dict.get("connect_timeout_ms") {
            let n = v
                .try_to::<i64>()
                .map_err(|_| "connect_timeout_ms must be an integer")?;
            if n < 100 {
                return Err("connect_timeout_ms must be >= 100".to_string());
            }
            opts.connect_timeout_ms = n as u64;
        }

        if let Some(v) = dict.get("wait_timeout_ms") {
            let n = v
                .try_to::<i64>()
                .map_err(|_| "wait_timeout_ms must be an integer")?;
            if n < 100 {
                return Err("wait_timeout_ms must be >= 100".to_string());
            }
            opts.wait_timeout_ms = n as u64;
        }

        if let Some(v) = dict.get("ssl_mode") {
            let s = v.try_to::<String>().map_err(|_| "ssl_mode must be a String")?;
            opts.ssl_mode = Some(SslMode::parse(&s)?);
        }

        if let Some(v) = dict.get("ssl_root_cert") {
            let s = v
                .try_to::<String>()
                .map_err(|_| "ssl_root_cert must be a file path String")?;
            if !s.is_empty() {
                opts.ssl_root_cert = Some(s);
            }
        }

        if let Some(v) = dict.get("application_name") {
            let s = v
                .try_to::<String>()
                .map_err(|_| "application_name must be a String")?;
            if !s.is_empty() {
                opts.application_name = Some(s);
            }
        }

        Ok(opts)
    }
}

/// Custom certificate verifier used ONLY for `ssl_mode = "require"` or `"prefer"`
/// when no explicit CA certificate is provided (matches libpq `sslmode=require` semantics:
/// encrypts traffic over TLS without rejecting self-signed server certificates).
#[derive(Debug)]
struct NoCertificateVerification;

impl ServerCertVerifier for NoCertificateVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

/// Extracts `sslmode=verify-full` / `sslmode=verify-ca` from a connection string before passing
/// to `tokio_postgres::Config::from_str` (which only recognizes disable/prefer/require).
fn preprocess_connection_string(conn_str: &str) -> (String, Option<SslMode>) {
    let mut detected = None;
    let mut normalized = conn_str.to_string();

    for (needle, replacement) in [
        ("sslmode=verify-full", "sslmode=require"),
        ("sslmode=verify-ca", "sslmode=require"),
        ("sslmode=VERIFY-FULL", "sslmode=require"),
        ("sslmode=VERIFY-CA", "sslmode=require"),
    ] {
        if normalized.contains(needle) {
            normalized = normalized.replace(needle, replacement);
            detected = Some(SslMode::VerifyFull);
        }
    }

    (normalized, detected)
}

pub fn build_pg_config_from_url(
    url: &str,
    opts: &PoolOptions,
) -> Result<(PgConfig, SslMode), String> {
    let (normalized, url_verify_mode) = preprocess_connection_string(url);
    let mut cfg = PgConfig::from_str(&normalized)
        .map_err(|e| format!("Invalid PostgreSQL connection string: {}", e))?;

    let effective_ssl = opts.ssl_mode.or(url_verify_mode).unwrap_or_else(|| {
        match cfg.get_ssl_mode() {
            tokio_postgres::config::SslMode::Disable => SslMode::Disable,
            tokio_postgres::config::SslMode::Prefer => SslMode::Prefer,
            tokio_postgres::config::SslMode::Require => SslMode::Require,
            _ => SslMode::Prefer,
        }
    });

    apply_common_options(&mut cfg, effective_ssl, opts);
    Ok((cfg, effective_ssl))
}

pub fn build_pg_config_from_params(
    host: &str,
    port: u16,
    dbname: &str,
    user: &str,
    password: &str,
    opts: &PoolOptions,
) -> (PgConfig, SslMode) {
    let mut cfg = PgConfig::new();
    cfg.host(host);
    cfg.port(port);
    cfg.dbname(dbname);
    cfg.user(user);
    if !password.is_empty() {
        cfg.password(password);
    }

    let effective_ssl = opts.ssl_mode.unwrap_or(SslMode::Prefer);
    apply_common_options(&mut cfg, effective_ssl, opts);
    (cfg, effective_ssl)
}

fn apply_common_options(cfg: &mut PgConfig, ssl_mode: SslMode, opts: &PoolOptions) {
    cfg.connect_timeout(Duration::from_millis(opts.connect_timeout_ms));

    match ssl_mode {
        SslMode::Disable => {
            cfg.ssl_mode(tokio_postgres::config::SslMode::Disable);
        }
        SslMode::Prefer => {
            cfg.ssl_mode(tokio_postgres::config::SslMode::Prefer);
        }
        SslMode::Require | SslMode::VerifyFull => {
            cfg.ssl_mode(tokio_postgres::config::SslMode::Require);
        }
    }

    if let Some(app_name) = &opts.application_name {
        if cfg.get_application_name().is_none() {
            cfg.application_name(app_name);
        }
    }
}

pub fn build_tls_connector(
    ssl_mode: SslMode,
    ssl_root_cert: Option<&str>,
) -> Result<MakeRustlsConnect, String> {
    init_crypto();

    let use_strict_verification = ssl_mode == SslMode::VerifyFull || ssl_root_cert.is_some();

    let client_config = if use_strict_verification {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

        if let Some(cert_path) = ssl_root_cert {
            let file = File::open(cert_path)
                .map_err(|e| format!("Failed to open ssl_root_cert '{}': {}", cert_path, e))?;
            let mut reader = BufReader::new(file);
            let certs = rustls_pemfile::certs(&mut reader)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("Failed to parse PEM certificates in '{}': {}", cert_path, e))?;

            if certs.is_empty() {
                return Err(format!("No PEM certificates found in '{}'", cert_path));
            }
            for cert in certs {
                root_store
                    .add(cert)
                    .map_err(|e| format!("Invalid root certificate in '{}': {}", cert_path, e))?;
            }
        }

        ClientConfig::builder()
            .with_root_certificates(root_store)
            .with_no_client_auth()
    } else {
        ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
            .with_no_client_auth()
    };

    Ok(MakeRustlsConnect::new(client_config))
}

pub fn build_pool(
    pg_config: PgConfig,
    ssl_mode: SslMode,
    opts: &PoolOptions,
) -> Result<Pool, String> {
    let tls = build_tls_connector(ssl_mode, opts.ssl_root_cert.as_deref())?;
    let mgr_config = ManagerConfig {
        recycling_method: RecyclingMethod::Fast,
    };
    let mgr = Manager::from_config(pg_config, tls, mgr_config);

    let timeouts = Timeouts {
        wait: Some(Duration::from_millis(opts.wait_timeout_ms)),
        create: Some(Duration::from_millis(opts.connect_timeout_ms)),
        recycle: Some(Duration::from_millis(opts.connect_timeout_ms)),
    };

    Pool::builder(mgr)
        .max_size(opts.max_pool_size)
        .timeouts(timeouts)
        .runtime(Runtime::Tokio1)
        .build()
        .map_err(|e| format!("Failed to build PostgreSQL connection pool: {}", e))
}
