//! Test doubles: a transport that answers by URL path and a scripted WebSocket, so whole client calls run
//! against the exchanges' documented example responses.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::{
    Credentials, ExchangeError, HttpRequest, HttpResponse, Keys, LocalKeys, OAuth2, ScopeProbe,
    Transport, WsFrame, WsLink, PASSPHRASE,
};

type Script = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Answers each request with the body registered for its path (the longest registered prefix wins).
#[derive(Default)]
pub struct FakeTransport {
    routes: Mutex<HashMap<String, (u16, String)>>,
    pub sent: Mutex<Vec<HttpRequest>>,
    script: Mutex<Option<Script>>,
    pub ws_sent: Arc<Mutex<Vec<String>>>,
    pub ws_urls: Mutex<Vec<String>>,
    /// Answers by path and a piece of the query string (checked before `routes`).
    query_routes: Mutex<Vec<(String, String, u16, String)>>,
    /// OAuth answers by token URL: the scopes a token carries (or the error), and the probe's answer.
    oauth_scopes: Mutex<HashMap<String, ScopesAnswer>>,
    oauth_probes: Mutex<HashMap<String, ScopeProbe>>,
    /// Token requests seen: (token URL, scope asked for).
    pub oauth_asked: Mutex<Vec<(String, Option<String>)>>,
}

impl FakeTransport {
    pub fn route(&self, path: &str, body: &str) {
        self.route_status(path, 200, body);
    }
    pub fn route_status(&self, path: &str, status: u16, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), (status, body.to_string()));
    }
    /// Answers requests to `path` whose query string contains `query`.
    pub fn route_query(&self, path: &str, query: &str, body: &str) {
        self.query_routes.lock().unwrap().push((
            path.to_string(),
            query.to_string(),
            200,
            body.to_string(),
        ));
    }
    /// What the token endpoint at `token_url` says: the scopes of a fresh token (or an error), and the answer to
    /// a probe.
    pub fn oauth(&self, token_url: &str, scopes: ScopesAnswer, probe: ScopeProbe) {
        self.oauth_scopes
            .lock()
            .unwrap()
            .insert(token_url.to_string(), scopes);
        self.oauth_probes
            .lock()
            .unwrap()
            .insert(token_url.to_string(), probe);
    }
    /// Answers each WebSocket frame sent with these frames; the connection ends when they run out.
    pub fn ws_script(&self, f: impl Fn(&str) -> Vec<String> + Send + Sync + 'static) {
        *self.script.lock().unwrap() = Some(Arc::new(f));
    }
    pub fn paths(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .map(|r| path_of(&r.url))
            .collect()
    }
}

fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let path = rest.find('/').map(|i| &rest[i..]).unwrap_or("/");
    path.split('?').next().unwrap_or(path).to_string()
}

#[async_trait]
impl Transport for FakeTransport {
    async fn send(
        &self,
        req: HttpRequest,
        _keys: Option<&dyn Keys>,
    ) -> Result<HttpResponse, ExchangeError> {
        let path = path_of(&req.url);
        let query = req
            .url
            .split_once('?')
            .map(|x| x.1.to_string())
            .unwrap_or_default();
        self.sent.lock().unwrap().push(req);
        if let Some((_, _, status, body)) = self
            .query_routes
            .lock()
            .unwrap()
            .iter()
            .find(|(p, q, ..)| *p == path && query.contains(q.as_str()))
        {
            return Ok(HttpResponse {
                status: *status,
                body: body.clone().into_bytes(),
            });
        }
        let routes = self.routes.lock().unwrap();
        let hit = routes
            .iter()
            .filter(|(p, _)| path.starts_with(p.as_str()))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, r)| r.clone());
        match hit {
            Some((status, body)) => Ok(HttpResponse {
                status,
                body: body.into_bytes(),
            }),
            None => Err(ExchangeError::Network(format!("no route for {path}"))),
        }
    }

    async fn oauth2_scopes(
        &self,
        grant: &OAuth2,
        _keys: &dyn Keys,
    ) -> Result<Option<Vec<String>>, ExchangeError> {
        self.oauth_asked
            .lock()
            .unwrap()
            .push((grant.token_url.clone(), grant.scope.clone()));
        match self.oauth_scopes.lock().unwrap().get(&grant.token_url) {
            Some(Ok(s)) => Ok(s.clone()),
            Some(Err(e)) => Err(ExchangeError::Refused(e.clone())),
            None => Err(ExchangeError::Network(format!(
                "no token endpoint {}",
                grant.token_url
            ))),
        }
    }

    async fn oauth2_probe(
        &self,
        grant: &OAuth2,
        _keys: &dyn Keys,
        scope: &str,
    ) -> Result<ScopeProbe, ExchangeError> {
        self.oauth_asked
            .lock()
            .unwrap()
            .push((grant.token_url.clone(), Some(scope.to_string())));
        self.oauth_probes
            .lock()
            .unwrap()
            .get(&grant.token_url)
            .cloned()
            .ok_or_else(|| ExchangeError::Network(format!("no token endpoint {}", grant.token_url)))
    }

    async fn ws(&self, url: &str) -> Result<Box<dyn WsLink>, ExchangeError> {
        self.ws_urls.lock().unwrap().push(url.to_string());
        Ok(Box::new(FakeWs {
            script: self.script.lock().unwrap().clone(),
            sent: self.ws_sent.clone(),
            queue: VecDeque::new(),
        }))
    }
}

struct FakeWs {
    script: Option<Script>,
    sent: Arc<Mutex<Vec<String>>>,
    queue: VecDeque<String>,
}

#[async_trait]
impl WsLink for FakeWs {
    async fn send(&mut self, text: String) -> Result<(), ExchangeError> {
        if let Some(s) = &self.script {
            self.queue.extend(s(&text));
        }
        self.sent.lock().unwrap().push(text);
        Ok(())
    }
    async fn send_login(&mut self, template: String, keys: &dyn Keys) -> Result<(), ExchangeError> {
        let p = keys.local_passphrase().unwrap_or_default();
        self.send(template.replace(PASSPHRASE, &crate::json_escape(&p)))
            .await
    }
    async fn pong(&mut self, _payload: Vec<u8>) -> Result<(), ExchangeError> {
        Ok(())
    }
    async fn ping(&mut self, _payload: Vec<u8>) -> Result<(), ExchangeError> {
        Ok(())
    }
    async fn recv(&mut self) -> Option<Result<WsFrame, ExchangeError>> {
        self.queue.pop_front().map(|t| Ok(WsFrame::Text(t)))
    }
}

/// What a fake token endpoint says about a grant's scopes: the scopes of a fresh token, or a refusal.
type ScopesAnswer = Result<Option<Vec<String>>, String>;

/// A client on a fresh fake transport.
pub fn client() -> (crate::Client, Arc<FakeTransport>) {
    let t = Arc::new(FakeTransport::default());
    (crate::Client::with_transport(t.clone()), t)
}

pub fn keys(key: &str, secret: &str, passphrase: Option<&str>) -> LocalKeys {
    LocalKeys {
        account: 1,
        creds: Credentials {
            key: key.into(),
            secret: secret.into(),
            passphrase: passphrase.map(str::to_string),
            ..Default::default()
        },
    }
}
