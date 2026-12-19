//! `llm.openai-compat`: the OpenAI-compatible wire protocol as an `llm` provider service (`llm:openai-compat`).
//!
//! The kernel's LLM gateway routes a feature plugin's request here when the owner's AI settings use this
//! protocol. Requests leave through the kernel's `LlmHttp`, which only reaches the configured address and
//! attaches the key there (this plugin holds `secrets:llm` for that and never sees the key).

use std::sync::Arc;

use sealpilot_ai::Protocol;
use sealpilot_ai_kit::provider::ProtocolProvider;
use sealpilot_kernel::{BoxFuture, Ctx, LlmProvider, Manifest, Plugin, Result};
use serde_json::Value;

pub const ID: &str = "llm.openai-compat";

pub struct Provider;

sealpilot_kernel::builtin!(|| Box::new(Provider));

/// The plugin, for test kernels that do not link the built-ins.
pub fn plugin() -> Box<dyn Plugin> {
    Box::new(Provider)
}

impl Plugin for Provider {
    fn manifest(&self) -> &'static Manifest {
        sealpilot_kernel::manifest!("plugin.toml")
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let p: Arc<dyn LlmProvider> = Arc::new(ProtocolProvider(Protocol::OpenAi));
            ctx.provide::<dyn LlmProvider>("openai-compat", p)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    sealpilot_kernel::assert_manifest!("plugin.toml");
}
