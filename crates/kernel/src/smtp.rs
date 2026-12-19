//! Kernel-mediated SMTP submission (email channels).
//!
//! SMTP is not HTTPS, so it cannot go through [`crate::EgressClient`]; giving a plugin raw sockets would undo
//! every egress rule. Instead the kernel submits the message itself, with the same rules as HTTPS egress:
//!
//! - the server name is either a manifest `net:` host, or a *public field of an adopted row the plugin owns*
//!   (`adopted/channels/<id>/smtp_host`): the owner typed it into the channel form, so it is the owner's choice,
//!   not the plugin's. A secret field can never be used as a host, so no secret can leak through DNS;
//! - every resolved address must be public, and the transport connects to those addresses only;
//! - TLS is mandatory: implicit on port 465, STARTTLS (required, not opportunistic) on any other port, with the
//!   certificate checked against the server name;
//! - the password is a [`SecretRef`] the kernel attaches; the plugin never holds it. The kernel loads it only after
//!   every other check passed (host, grant, DNS, public addresses), holds it in a [`crate::vault::SecretBytes`]
//!   (wiped on drop), and the transport turns it into lettre's credentials only for the `AUTH` exchange
//!   ([`crate::transport::LettreSmtp`] lists what lettre keeps that cannot be wiped);
//! - use is audited as `smtp:<host>` (no addresses, no content).

use crate::ctx::Ctx;
use crate::egress::is_public_ip;
use crate::error::{KernelError, Result};
use crate::transport::SmtpWire;
use crate::vault::SecretRef;

/// A value given in plain text, or read by the kernel from a secret or adopted field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sourced {
    Plain(String),
    Ref(SecretRef),
}

/// One message to submit.
#[derive(Debug, Clone)]
pub struct SmtpRequest {
    /// The server name: a plain `net:` host, or a public adopted field.
    pub host: Sourced,
    /// The port, as text (the channel form stores it as text).
    pub port: Sourced,
    pub username: Sourced,
    pub password: SecretRef,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// A plugin's SMTP client.
#[derive(Clone)]
pub struct SmtpClient {
    ctx: Ctx,
}

impl SmtpClient {
    pub(crate) fn new(ctx: Ctx) -> SmtpClient {
        SmtpClient { ctx }
    }

    /// Resolves a non-secret value. A `Ref` must be a public adopted field or a held value of this plugin;
    /// returns the value and whether it is owner-configured (an adopted field).
    async fn value(&self, v: &Sourced) -> Result<(String, bool)> {
        match v {
            Sourced::Plain(s) => Ok((s.clone(), false)),
            Sourced::Ref(r) if r.scope() == "adopted" => {
                if !crate::adopt::is_public_field(&self.ctx, r).await? {
                    return Err(self.ctx.deny("smtp:secret-as-address"));
                }
                let k = self.ctx.kernel()?;
                let b = k.secrets.load(r).await?;
                let s = String::from_utf8(b.expose().to_vec())
                    .map_err(|_| KernelError::Unavailable("not text".into()))?;
                Ok((s, true))
            }
            Sourced::Ref(_) => Err(self.ctx.deny("smtp:secret-as-address")),
        }
    }

    /// Builds the message exactly as `sealpilot-notify` does: From, To, Subject, `text/plain`, body.
    fn message(&self, req: &SmtpRequest) -> Result<lettre::Message> {
        use lettre::message::header::ContentType;
        let bad = |what: &str| KernelError::EgressRefused(format!("invalid {what} address"));
        lettre::Message::builder()
            .from(req.from.trim().parse().map_err(|_| bad("from"))?)
            .to(req.to.trim().parse().map_err(|_| bad("to"))?)
            .subject(req.subject.clone())
            .header(ContentType::TEXT_PLAIN)
            .body(req.text.clone())
            .map_err(|e| KernelError::EgressRefused(e.to_string()).into())
    }

    /// Submits one message.
    pub async fn send(&self, req: SmtpRequest) -> Result<()> {
        let (host, owner_host) = self.value(&req.host).await?;
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        let (port, _) = self.value(&req.port).await?;
        let port: u16 = port
            .trim()
            .parse()
            .map_err(|_| KernelError::EgressRefused("the SMTP port must be a number".into()))?;
        if port == 0 {
            return Err(KernelError::EgressRefused("the SMTP port must be a number".into()).into());
        }
        let (username, _) = self.value(&req.username).await?;
        let message = self.message(&req)?;
        if host.is_empty()
            || host.parse::<std::net::IpAddr>().is_ok()
            || host.contains(['/', '@', ':'])
        {
            return Err(
                KernelError::EgressRefused("the SMTP server must be a host name".into()).into(),
            );
        }
        if !owner_host && !self.ctx.grants().allows_host(&host) {
            return Err(self.ctx.deny(format!("net:{host}")));
        }
        let k = self.ctx.kernel()?;
        let addrs = tokio::time::timeout(k.limits.egress_timeout, k.resolver.resolve(&host, port))
            .await
            .map_err(|_| KernelError::EgressRefused(format!("{host}: DNS timed out")))?
            .map_err(|e| KernelError::EgressRefused(format!("{host}: does not resolve: {e}")))?;
        if addrs.is_empty() {
            return Err(KernelError::EgressRefused(format!("{host}: does not resolve")).into());
        }
        if let Some(bad) = addrs.iter().find(|a| !is_public_ip(a.ip())) {
            tracing::warn!(plugin = %self.ctx.id(), %host, ip = %bad.ip(), "SMTP to a non-public address refused");
            return Err(KernelError::EgressRefused(format!(
                "{host} resolves to a non-public address"
            ))
            .into());
        }
        let (password, label) = crate::secret_use::load_for(&self.ctx, &req.password).await?;
        let wire = SmtpWire {
            host: host.clone(),
            addrs,
            port,
            implicit_tls: port == 465,
            username: username.trim().to_string(),
            password,
            message,
            timeout: k.limits.egress_timeout,
        };
        self.ctx.allow(&format!("smtp:{host}"));
        self.ctx.allow(&label);
        // For scrubbing the error only; wiped when this returns.
        let secret_copy = crate::vault::SecretBytes::new(wire.password.expose().to_vec());
        k.smtp.send(wire).await.map_err(|e| {
            let msg = format!("{e:#}");
            let clean = crate::secret_use::scrub(&msg, secret_copy.expose());
            anyhow::anyhow!(clean)
        })
    }
}
