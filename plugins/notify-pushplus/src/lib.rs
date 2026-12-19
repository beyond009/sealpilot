//! `notify.pushplus`: PushPlus to WeChat. The token is a body field, set by the kernel.

use sealpilot_plugin_notify_common::kernel::{
    self, BoxFuture, EgressRequest, Manifest, Plugin, Result, SecretPlacement,
};
use sealpilot_plugin_notify_common::notify::format;
use sealpilot_plugin_notify_common::{post_checked, ChannelPlugin, Kind, SendArgs};

pub struct Pushplus;

impl Kind for Pushplus {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let req = EgressRequest::post(format::PUSHPLUS_SEND)
                .json(&format::pushplus_body(a.title, a.text))?
                .with_secret(
                    a.fields.secret("token")?,
                    SecretPlacement::JsonField("token".into()),
                );
            post_checked(a.ctx, "pushplus", req).await
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Pushplus)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_notify_common::kernel::assert_manifest!("plugin.toml");
}
