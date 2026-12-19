//! Secret and model backends for the kernel, over the app's sealed secrets and AI settings.

use async_trait::async_trait;
use sealpilot_kernel::events::LlmRequest;
use sealpilot_kernel::{
    KernelError, LlmBackend, LlmResponse, Result, SecretBackend, SecretBytes, SecretRef,
};

use super::StateCell;
use crate::ai::{self, Feature};

/// Exchange account keys (`exchange/<account>/<key|secret|passphrase>`) and the AI key (`llm/<preset>` or
/// `llm/default`), opened with the app's sealer. The kernel's vault uses them to sign or attach on a plugin's
/// behalf; the bytes never reach a plugin.
pub struct SealedSecrets {
    pub cell: StateCell,
}

fn unavailable(r: &SecretRef) -> anyhow::Error {
    KernelError::Unavailable(format!("no secret {r}")).into()
}

#[async_trait]
impl SecretBackend for SealedSecrets {
    async fn load(&self, r: &SecretRef) -> Result<SecretBytes> {
        let s = self.cell.get()?;
        let parts: Vec<&str> = r.path().split('/').collect();
        match parts.as_slice() {
            ["exchange", id, field] => {
                let id: i64 = id.parse().map_err(|_| unavailable(r))?;
                let sealed: Option<String> =
                    sqlx::query_scalar("SELECT secret FROM accounts WHERE id = ?")
                        .bind(id)
                        .fetch_optional(&s.db)
                        .await?;
                let sealed = sealed
                    .filter(|x| !x.is_empty())
                    .ok_or_else(|| unavailable(r))?;
                let plain = s
                    .sealer
                    .open(&format!("account:{id}"), &sealed)
                    .map_err(|_| unavailable(r))?;
                let creds: sealpilot_exchange::Credentials =
                    serde_json::from_slice(&plain).map_err(|_| unavailable(r))?;
                let v = match *field {
                    "key" => creds.key.clone(),
                    "secret" => creds.secret.clone(),
                    "passphrase" => creds.passphrase.clone().unwrap_or_default(),
                    _ => return Err(unavailable(r)),
                };
                if v.is_empty() {
                    return Err(unavailable(r));
                }
                Ok(SecretBytes::new(v.into_bytes()))
            }
            ["llm", provider] => {
                let set = ai::load(&s).await;
                if *provider != "default" && *provider != set.preset {
                    return Err(unavailable(r));
                }
                let key = ai::key_for(&s, &set.base_url)
                    .await
                    .map_err(|_| unavailable(r))?;
                Ok(SecretBytes::new(key.into_bytes()))
            }
            _ => Err(unavailable(r)),
        }
    }
}

/// The configured model, through `crates/ai`. A request needs the AI master switch on; it counts against the
/// daily request limit and is recorded in `ai_usage` as feature `plugins`. The kernel has already run the privacy
/// filter (labels stripped, secrets refused) before this sees the request.
pub struct AppLlm {
    pub cell: StateCell,
}

#[async_trait]
impl LlmBackend for AppLlm {
    async fn complete(&self, req: &LlmRequest) -> Result<LlmResponse> {
        let s = self.cell.get()?;
        if !req.tools.is_empty() {
            return Err(KernelError::Unavailable(
                "tool calls are not available to plugins yet".into(),
            )
            .into());
        }
        let (set, cfg) = ai::ready(&s, Feature::Plugins)
            .await
            .map_err(KernelError::Unavailable)?;
        let mut system = Vec::new();
        let mut turns = Vec::new();
        for m in &req.messages {
            match m.role.as_str() {
                "system" => system.push(m.content.as_str()),
                "assistant" => turns.push(sealpilot_ai::Turn {
                    role: sealpilot_ai::Role::Assistant,
                    content: m.content.clone(),
                }),
                _ => turns.push(sealpilot_ai::Turn {
                    role: sealpilot_ai::Role::User,
                    content: m.content.clone(),
                }),
            }
        }
        if !turns
            .last()
            .is_some_and(|t| matches!(t.role, sealpilot_ai::Role::User))
        {
            return Err(KernelError::InvalidConfig(vec![
                "the last message must be from the user".into()
            ])
            .into());
        }
        let run = ai::Run::new(&s, &set, Feature::Plugins).await;
        let r = sealpilot_ai::ask(
            &s.push_http,
            &cfg,
            &system.join("\n\n"),
            &turns,
            &[],
            &sealpilot_ai::NoTools,
            1,
            &|| run.gate(),
            &|u| run.meter(u),
        )
        .await;
        run.finish().await;
        let a = r.map_err(|e| KernelError::Unavailable(e.to_string()))?;
        tracing::info!(plugin = %req.plugin, purpose = %req.purpose, "plugin model request");
        Ok(LlmResponse {
            text: a.text,
            model: Some(cfg.model.clone()),
            tool_calls: Vec::new(),
            usage: Some(serde_json::json!({"input": a.usage.input, "output": a.usage.output})),
        })
    }
}
