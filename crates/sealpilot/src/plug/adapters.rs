//! The secret backend for the kernel, over the app's sealed secrets.

use async_trait::async_trait;
use sealpilot_kernel::{KernelError, Result, SecretBackend, SecretBytes, SecretRef};

use super::StateCell;

/// Exchange account keys (`exchange/<account>/<key|secret|passphrase>`) and the AI key (`llm/default`, or
/// `llm/<preset>` for the preset in the AI settings), opened with the app's sealer. The kernel's vault uses them to sign or attach on a plugin's
/// behalf; the bytes never reach a plugin.
pub struct SealedSecrets {
    pub cell: StateCell,
}

/// The app's sealer, for [`sealpilot_kernel::SealedRows`]: the adopted rows (`channels`, `push_subscriptions`,
/// the `vapid` setting) are opened and sealed with the same contexts the app always used (`channel:<id>`,
/// `push:<id>`, `vapid`), so stored channels keep working with no re-setup.
pub struct AppSealOps {
    pub cell: StateCell,
}

impl sealpilot_kernel::SealOps for AppSealOps {
    fn open(&self, context: &str, sealed: &str) -> anyhow::Result<Vec<u8>> {
        self.cell.get()?.sealer.open(context, sealed)
    }

    fn seal(&self, context: &str, plain: &[u8]) -> anyhow::Result<String> {
        self.cell.get()?.sealer.seal(context, plain)
    }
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
                    "ws_key" => creds.ws_key.clone().unwrap_or_default(),
                    "ws_secret" => creds.ws_secret.clone().unwrap_or_default(),
                    _ => return Err(unavailable(r)),
                };
                if v.is_empty() {
                    return Err(unavailable(r));
                }
                Ok(SecretBytes::new(v.into_bytes()))
            }
            ["llm", provider] => {
                let set = super::llm::load(&s.db).await;
                if *provider != "default" && *provider != set.preset {
                    return Err(unavailable(r));
                }
                let key = super::llm::key_for(&s, &set.base_url)
                    .await
                    .map_err(|_| unavailable(r))?;
                Ok(SecretBytes::new(key.into_bytes()))
            }
            _ => Err(unavailable(r)),
        }
    }
}
