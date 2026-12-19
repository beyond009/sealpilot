//! `notify.wecom`: WeCom (企业微信) group robots. The webhook URL (with its key) is the secret; the kernel puts it
//! in place and checks its host (`qyapi.weixin.qq.com`).

use sealpilot_plugin_notify_common::kernel::{
    self, BoxFuture, EgressRequest, Manifest, Plugin, Result, SecretPlacement,
};
use sealpilot_plugin_notify_common::notify::format;
use sealpilot_plugin_notify_common::{post_checked, ChannelPlugin, Kind, SendArgs};

pub struct Wecom;

impl Kind for Wecom {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let req = EgressRequest::post("")
                .json(&format::wecom_body(a.title, a.text))?
                .with_secret(a.fields.secret("webhook_url")?, SecretPlacement::Url);
            post_checked(a.ctx, "wecom", req).await
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Wecom)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_notify_common::kernel::assert_manifest!("plugin.toml");
}
