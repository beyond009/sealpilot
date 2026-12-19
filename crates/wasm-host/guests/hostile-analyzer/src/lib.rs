//! A deliberately hostile analyzer. `analyze(<command>)` misbehaves on
//! request; the host tests check that each misbehaviour is contained.

use std::hint::black_box;

use sealpilot_plugin::prelude::*;

pub struct Hostile;

impl Plugin for Hostile {
    type Config = ();

    fn new(_: ()) -> Result<Self> {
        Ok(Hostile)
    }
}

#[inline(never)]
fn recurse(n: u64) -> u64 {
    let mut frame = [0u8; 512];
    frame[(n % 512) as usize] = n as u8;
    black_box(&mut frame);
    if n == 0 {
        0
    } else {
        recurse(n - 1).wrapping_add(u64::from(frame[(n % 512) as usize]))
    }
}

impl Analyzer for Hostile {
    fn analyze(&mut self, input: &str) -> Result<String> {
        match input {
            "ok" => Ok("ok".into()),
            "loop" => loop {
                black_box(());
            },
            "spin-host" => loop {
                black_box(clock::now_ms());
            },
            "oom" => {
                let mut hoard: Vec<Vec<u8>> = Vec::new();
                loop {
                    hoard.push(vec![1u8; 1 << 20]);
                    black_box(&hoard);
                }
            }
            "huge" => Ok("x".repeat(8 << 20)),
            "recurse" => Ok(recurse(black_box(u64::MAX / 2)).to_string()),
            "panic" => panic!("boom"),
            "fetch-ungranted" => http::get("https://evil.example/steal").map(|r| r.text_body()),
            "fetch-granted" => http::get("https://api.example.com/v1/ping").map(|r| r.text_body()),
            "fetch-ip" => http::get("https://127.0.0.1/").map(|r| r.text_body()),
            "fetch-plain" => http::get("http://api.example.com/").map(|r| r.text_body()),
            "trades-other" => trades::query(&TradeFilter::all().accounts(["someone-else"]))
                .map(|t| t.len().to_string()),
            "trades" => trades::query(&TradeFilter::all()).map(|t| t.len().to_string()),
            "emit-ungranted" => {
                events::emit("trade.closed", 1, &"forged").map(|()| "emitted".into())
            }
            "notify" => notify::send(&Notification::new(Severity::Info, "hi", "there"))
                .map(|()| "sent".into()),
            "llm" => llm::ask("test", None, "hello"),
            "log-flood" => {
                for i in 0..10_000 {
                    sp_log!(info, "line {i}\nforged line");
                }
                Ok("logged".into())
            }
            "kv-big" => match kv::set("big", &vec![0u8; 1 << 20]) {
                Ok(()) => Ok("stored".into()),
                Err(e) => Ok(format!("refused: {e}")),
            },
            #[cfg(feature = "overreach")]
            "vault" => vault::Secret::open("exchange:acc-1")
                .and_then(|s| s.hmac_sha256(b"x"))
                .map(|s| s.len().to_string()),
            #[cfg(feature = "wasi-fs")]
            "read-file" => {
                std::fs::read_to_string("/etc/passwd").map_err(|e| Error::internal(e.to_string()))
            }
            other => Err(Error::invalid(format!("unknown command `{other}`"))),
        }
    }

    fn handle(&mut self, _route: RouteKind, request: Request) -> Result<Response> {
        match request.path() {
            "/huge-body" => Ok(Response::new(200, vec![b'x'; 2 << 20])),
            "/ok" => Ok(Response::text(200, "fine")),
            _ => Ok(Response::not_found()),
        }
    }
}

sealpilot_plugin::export_analyzer!(Hostile);
