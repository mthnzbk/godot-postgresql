use std::sync::OnceLock;
use tokio::runtime::{Builder, Runtime};

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static CRYPTO_INIT: OnceLock<()> = OnceLock::new();

/// Ensures the rustls ring CryptoProvider is installed once per process.
pub fn init_crypto() {
    CRYPTO_INIT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Returns a reference to the shared global multi-threaded Tokio runtime.
pub fn runtime() -> &'static Runtime {
    init_crypto();
    RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .enable_all()
            .thread_name("godot-pg-worker")
            .build()
            .expect("Failed to initialize Tokio runtime for GodotPostgreSQL")
    })
}
