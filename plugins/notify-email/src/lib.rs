//! `notify.email`: email over the owner's SMTP server, submitted by the kernel's SMTP facility.
//!
//! The server, port and user name are read by the kernel from the channel row itself, so the host is the owner's
//! choice and needs no `net:` grant; the password is attached by the kernel. An *unsaved* config (the setup
//! form's test) has no row yet, so its host would need a `net:` grant and is refused: test an email channel by
//! id after storing it (see the wiring note).

use sealpilot_plugin_notify_common::kernel::{
    self, BoxFuture, Manifest, Plugin, Result, SmtpRequest,
};
use sealpilot_plugin_notify_common::notify::format;
use sealpilot_plugin_notify_common::{ChannelPlugin, Kind, SendArgs};

pub struct Email;

impl Kind for Email {
    fn manifest(&self) -> &'static Manifest {
        kernel::manifest!("plugin.toml")
    }

    fn send<'a>(&'a self, a: SendArgs<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let f = a.fields;
            a.ctx
                .smtp()
                .send(SmtpRequest {
                    host: f.sourced("smtp_host")?,
                    port: f.sourced("smtp_port")?,
                    username: f.sourced("username")?,
                    password: f.secret("password")?,
                    from: f.public("from")?,
                    to: f.public("to")?,
                    subject: format::email_subject(a.title),
                    text: a.text.to_string(),
                })
                .await
        })
    }
}

/// The plugin, for an explicit plugin list (`KernelConfig::plugins`).
pub fn plugin() -> Box<dyn Plugin> {
    ChannelPlugin::boxed(Email)
}

kernel::builtin!(plugin);

#[cfg(test)]
mod tests {
    sealpilot_plugin_notify_common::kernel::assert_manifest!("plugin.toml");
}
