//! `notify.discord`: Discord channel webhooks. The webhook URL is the secret, so the kernel puts the whole URL
//! in place and checks its host against the manifest (`discord.com` and its aliases).

use sealpilot_plugin_notify_common::kernel::{
    self, BoxFuture, EgressRequest, Manifest, Plugin, Result, SecretPlacement,
};
use sealpilot_plugin_notify_common::notify::format;
use sealpilot_plugin_notify_common::{post_checked, ChannelPlugin, Kind, SendArgs};

pub struct Discord;

impl Kind for Discord {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let req = EgressRequest::post("")
                .json(&format::discord_body(a.title, a.text))?
                .with_secret(a.fields.secret("webhook_url")?, SecretPlacement::Url);
            post_checked(a.ctx, "discord", req).await
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Discord)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_notify_common::kernel::assert_manifest!("plugin.toml");
}
