//! Notifications to the owner: fan-out to every `NotifyChannel` provider, rate-limited per plugin.

use std::time::Duration;

use futures_util::future::join_all;
use serde::Serialize;

use crate::ctx::{lock, Ctx};
use crate::error::{KernelError, Result};
use crate::kernel::Kernel;
use crate::permissions::Permission;
use crate::services::{Notification, NotifyChannel};

/// How a send went, per channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NotifyReport {
    pub delivered: Vec<String>,
    pub failed: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct Notifier {
    ctx: Ctx,
}

impl Notifier {
    pub(crate) fn new(ctx: Ctx) -> Notifier {
        Notifier { ctx }
    }

    /// Sends to every channel. Needs `notify:send`; limited to `Limits::notify_per_hour` per plugin.
    pub async fn send(&self, mut n: Notification) -> Result<NotifyReport> {
        self.ctx.require(&Permission::NotifySend)?;
        let k = self.ctx.kernel()?;
        {
            let now = tokio::time::Instant::now();
            let hour = Duration::from_secs(3600);
            let mut w = lock(&self.ctx.shared.notify_window);
            while w.front().is_some_and(|t| now.duration_since(*t) >= hour) {
                w.pop_front();
            }
            if w.len() >= k.limits.notify_per_hour as usize {
                return Err(KernelError::RateLimited(format!(
                    "{} notifications per hour",
                    k.limits.notify_per_hour
                ))
                .into());
            }
            w.push_back(now);
        }
        n.plugin = self.ctx.id().to_string();
        self.ctx.allow("notify:send");
        fan_out(&k, &n).await
    }
}

/// Sends to every `NotifyChannel` provider at once, each under the listener timeout; one slow or failing
/// channel never holds up or fails the others.
pub(crate) async fn fan_out(k: &Kernel, n: &Notification) -> Result<NotifyReport> {
    let channels = k.services.all::<dyn NotifyChannel>();
    if channels.is_empty() {
        return Err(KernelError::Unavailable("no notification channel is enabled".into()).into());
    }
    let timeout = k.limits.listener_timeout;
    let results = join_all(channels.iter().map(|(name, ch)| async move {
        let r = match tokio::time::timeout(timeout, ch.send(n)).await {
            Ok(r) => r,
            Err(_) => Err(KernelError::Timeout(format!("channel {name}")).into()),
        };
        (name.clone(), r)
    }))
    .await;
    let mut report = NotifyReport::default();
    for (name, r) in results {
        match r {
            Ok(()) => report.delivered.push(name),
            Err(e) => report.failed.push((name, format!("{e:#}"))),
        }
    }
    Ok(report)
}

impl Kernel {
    /// Sends a notification from the app itself (rule alerts, reports) to every enabled channel. The app is not
    /// a plugin: no permission check and no per-plugin rate limit; `plugin` is set to `sealpilot`.
    pub async fn notify(&self, mut n: Notification) -> Result<NotifyReport> {
        n.plugin = "sealpilot".to_string();
        fan_out(self, &n).await
    }
}
