//! `notify.serverchan`: ServerChan (Server酱) to WeChat. The send key goes into the URL path, placed by the kernel.

use sealpilot_plugin_notify_common::kernel::{
    self, BoxFuture, EgressRequest, Manifest, Plugin, Result, SecretPlacement,
};
use sealpilot_plugin_notify_common::notify::format;
use sealpilot_plugin_notify_common::{post_checked, ChannelPlugin, Kind, SendArgs};

pub struct Serverchan;

impl Kind for Serverchan {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let req = EgressRequest::post(format::SERVERCHAN_SEND)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(format::serverchan_form(a.title, a.text))
                .with_secret(a.fields.secret("send_key")?, SecretPlacement::PathSegment);
            post_checked(a.ctx, "serverchan", req).await
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Serverchan)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_notify_common::kernel::assert_manifest!("plugin.toml");
}
