//! Shared composition state and Windows background service.
pub mod input;
#[cfg(windows)]
mod popup;
#[cfg(windows)]
mod server;
#[cfg(windows)]
pub mod settings;
#[cfg(windows)]
pub use server::Server;

#[cfg(test)]
fn shared_model() -> std::sync::Arc<xhim_core::Engine> {
    use std::sync::{Arc, LazyLock};
    static MODEL: LazyLock<Arc<xhim_core::Engine>> = LazyLock::new(|| {
        Arc::new(
            xhim_core::Engine::load(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"),
            )
            .unwrap(),
        )
    });
    MODEL.clone()
}
