//! `notify.resend`: email through Resend's API. The API key is a bearer token attached by the kernel; the
//! addresses are public fields of the channel.

use sealpilot_plugin_notify_common::kernel::{
    self, BoxFuture, EgressRequest, Manifest, Plugin, Result, SecretPlacement,
};
use sealpilot_plugin_notify_common::notify::format;
use sealpilot_plugin_notify_common::{post_checked, ChannelPlugin, Kind, SendArgs};

pub struct Resend;

impl Kind for Resend {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let from = a.fields.public("from")?;
            let to = a.fields.public("to")?;
            let req = EgressRequest::post(format::RESEND_SEND)
                .json(&format::resend_body(&from, &to, a.title, a.text))?
                .with_secret(a.fields.secret("api_key")?, SecretPlacement::Bearer);
            post_checked(a.ctx, "resend", req).await
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Resend)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_notify_common::kernel::assert_manifest!("plugin.toml");
}
