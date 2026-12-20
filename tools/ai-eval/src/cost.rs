//! What model calls cost, the running spend ledger, and the budget guard.
//!
//! - Prices: Anthropic's published per-million-token prices (platform.claude.com/docs/en/about-claude/pricing,
//!   checked 2026-12-20). Other providers' models have no built-in price: pass `--price IN,OUT` (USD per
//!   million tokens) from their pricing page, or the run refuses to start.
//! - Every real call is priced from the `usage` in its own response and appended to the ledger
//!   (`docs/ai-eval/ledger.jsonl`, one JSON object per call, no keys and no texts).
//! - Before every call the guard reserves the call's worst case (all input as cache writes, all of
//!   `max_tokens` as output); a call that could take the total over the cap minus the margin is not sent.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The owner's hard cap for real model calls, all runs together.
pub const CAP_USD: f64 = 20.0;
/// Kept free under the cap.
pub const MARGIN_USD: f64 = 1.0;

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub output: f64,
}

impl Price {
    pub fn simple(input: f64, output: f64) -> Price {
        Price {
            input,
            cache_write: input * 1.25,
            cache_read: input * 0.1,
            output,
        }
    }
}

/// Anthropic's prices (5-minute cache writes; the provider only uses those).
pub fn anthropic_price(model: &str) -> Option<Price> {
    let p = |input: f64, cw: f64, cr: f64, output: f64| Price {
        input,
        cache_write: cw,
        cache_read: cr,
        output,
    };
    let m = model.trim();
    Some(match m {
        "claude-fable-5-2" | "claude-mythos-5-2" => p(8.0, 10.0, 0.20, 40.0),
        "claude-fable-5-1" | "claude-mythos-5-1" => p(10.0, 12.5, 0.25, 50.0),
        "claude-fable-5" | "claude-mythos-5" => p(10.0, 12.5, 1.0, 50.0),
        "claude-opus-5-5" => p(4.0, 5.0, 0.20, 20.0),
        "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6" => {
            p(5.0, 6.25, 0.50, 25.0)
        }
        "claude-sonnet-5-5" => p(2.0, 2.5, 0.10, 10.0),
        "claude-sonnet-5" => p(2.0, 2.5, 0.20, 10.0),
        "claude-sonnet-4-6" => p(3.0, 3.75, 0.30, 15.0),
        // Prompts up to 100k tokens; the eval's prompts are far below that.
        "claude-haiku-5-5" => p(0.10, 0.125, 0.01, 0.50),
        "claude-haiku-4-5" => p(1.0, 1.25, 0.10, 5.0),
        _ => return None,
    })
}

/// The most a token of any known Claude model costs: used for a response from a model with no price.
pub fn worst_price() -> Price {
    anthropic_price("claude-fable-5-1").expect("known")
}

/// Tokens of one response, split the way they are billed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    /// Input not read from or written to the cache.
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl Tokens {
    pub fn usd(&self, p: &Price) -> f64 {
        (self.input as f64 * p.input
            + self.cache_write as f64 * p.cache_write
            + self.cache_read as f64 * p.cache_read
            + self.output as f64 * p.output)
            / 1e6
    }

    pub fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
    }

    /// From a response body of any of the three protocols.
    pub fn from_response(v: &Value) -> Tokens {
        let n = |p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
        if v.pointer("/usage/input_tokens").is_some() {
            // Anthropic: input_tokens excludes the cache parts.
            return Tokens {
                input: n("/usage/input_tokens"),
                cache_write: n("/usage/cache_creation_input_tokens"),
                cache_read: n("/usage/cache_read_input_tokens"),
                output: n("/usage/output_tokens"),
            };
        }
        if v.pointer("/usage/prompt_tokens").is_some() {
            // OpenAI-compatible: prompt_tokens includes cached tokens (DeepSeek reports prompt_cache_hit_tokens).
            let cached = n("/usage/prompt_tokens_details/cached_tokens")
                .max(n("/usage/prompt_cache_hit_tokens"));
            return Tokens {
                input: n("/usage/prompt_tokens").saturating_sub(cached),
                cache_write: 0,
                cache_read: cached,
                output: n("/usage/completion_tokens"),
            };
        }
        if v.get("usageMetadata").is_some() {
            let cached = n("/usageMetadata/cachedContentTokenCount");
            return Tokens {
                input: n("/usageMetadata/promptTokenCount").saturating_sub(cached),
                cache_write: 0,
                cache_read: cached,
                output: n("/usageMetadata/candidatesTokenCount")
                    + n("/usageMetadata/thoughtsTokenCount"),
            };
        }
        Tokens::default()
    }
}

/// One priced call, as the ledger keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// ms.
    pub ts: i64,
    pub run: String,
    pub case: String,
    /// `feature` or `judge`.
    pub kind: String,
    /// The feature the case exercises.
    #[serde(default)]
    pub feature: String,
    pub model: String,
    pub tokens: Tokens,
    pub usd: f64,
}

/// The running spend across all runs, and the guard in front of every call.
pub struct Budget {
    /// `None`: nothing is written (fake runs).
    path: Option<PathBuf>,
    cap: f64,
    margin: f64,
    state: Mutex<State>,
}

struct State {
    spent: f64,
    reserved: f64,
    entries: Vec<Entry>,
}

/// A reservation for one call in flight.
#[must_use]
pub struct Ticket(f64);

impl Budget {
    /// The real ledger at `path` (created if missing).
    pub fn open(path: &Path) -> anyhow::Result<Budget> {
        let entries = read_ledger(path)?;
        let spent = entries.iter().map(|e| e.usd).sum::<f64>() + 0.0;
        Ok(Budget {
            path: Some(path.to_path_buf()),
            cap: CAP_USD,
            margin: MARGIN_USD,
            state: Mutex::new(State {
                spent,
                reserved: 0.0,
                entries,
            }),
        })
    }

    /// A budget that writes nothing, for fake runs and tests.
    pub fn scratch(cap: f64) -> Budget {
        Budget {
            path: None,
            cap,
            margin: 0.0,
            state: Mutex::new(State {
                spent: 0.0,
                reserved: 0.0,
                entries: Vec::new(),
            }),
        }
    }

    pub fn spent(&self) -> f64 {
        self.state.lock().unwrap().spent
    }

    /// What may still be spent (cap minus margin minus spent).
    pub fn left(&self) -> f64 {
        let s = self.state.lock().unwrap();
        (self.cap - self.margin - s.spent - s.reserved).max(0.0)
    }

    pub fn cap(&self) -> f64 {
        self.cap
    }

    pub fn margin(&self) -> f64 {
        self.margin
    }

    /// Earlier entries (for estimates).
    pub fn entries(&self) -> Vec<Entry> {
        self.state.lock().unwrap().entries.clone()
    }

    /// Reserves `worst` USD for a call, or refuses when it could take the total over the cap minus the margin.
    pub fn reserve(&self, worst: f64) -> anyhow::Result<Ticket> {
        let mut s = self.state.lock().unwrap();
        if s.spent + s.reserved + worst > self.cap - self.margin {
            anyhow::bail!(
                "budget guard: this call could cost up to ${worst:.4}; spent ${:.4}, in flight ${:.4}, cap ${:.2} minus ${:.2} margin",
                s.spent,
                s.reserved,
                self.cap,
                self.margin
            );
        }
        s.reserved += worst;
        Ok(Ticket(worst))
    }

    /// Releases a reservation and books what the call actually cost.
    pub fn commit(&self, t: Ticket, entry: Option<Entry>) -> anyhow::Result<()> {
        let mut s = self.state.lock().unwrap();
        s.reserved = (s.reserved - t.0).max(0.0);
        let Some(e) = entry else {
            return Ok(());
        };
        s.spent += e.usd;
        if let Some(p) = &self.path {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)?;
            writeln!(f, "{}", serde_json::to_string(&e)?)?;
            f.sync_all()?;
        }
        s.entries.push(e);
        Ok(())
    }
}

pub fn read_ledger(path: &Path) -> anyhow::Result<Vec<Entry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path)?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

/// The worst case of one request: input from its size (at most 2.5 bytes a token, priced as cache writes),
/// output the whole `max_tokens`.
pub fn worst_case(body_bytes: usize, max_tokens: u64, p: &Price) -> f64 {
    let input = (body_bytes as f64 / 2.5).ceil();
    (input * p.cache_write.max(p.input) + max_tokens as f64 * p.output) / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prices_usage_and_the_guard() {
        let p = anthropic_price("claude-opus-5-5").unwrap();
        let t = Tokens::from_response(
            &json!({"usage": {"input_tokens": 1000, "cache_creation_input_tokens": 2000,
            "cache_read_input_tokens": 10000, "output_tokens": 500}}),
        );
        // 1000×4 + 2000×5 + 10000×0.2 + 500×20 = 26000 → $0.026
        assert!((t.usd(&p) - 0.026).abs() < 1e-9);
        let o = Tokens::from_response(
            &json!({"usage": {"prompt_tokens": 100, "prompt_cache_hit_tokens": 40, "completion_tokens": 7}}),
        );
        assert_eq!((o.input, o.cache_read, o.output), (60, 40, 7));
        let b = Budget::scratch(1.0);
        let t1 = b.reserve(0.6).unwrap();
        assert!(
            b.reserve(0.5).is_err(),
            "two calls in flight could pass the cap"
        );
        b.commit(
            t1,
            Some(Entry {
                ts: 0,
                run: "r".into(),
                case: "c".into(),
                kind: "feature".into(),
                feature: "chat".into(),
                model: "m".into(),
                tokens: Tokens::default(),
                usd: 0.2,
            }),
        )
        .unwrap();
        assert!((b.spent() - 0.2).abs() < 1e-9);
        assert!(b.reserve(0.5).is_ok());
        assert!(anthropic_price("gpt-x").is_none());
    }

    #[test]
    fn the_ledger_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("ai-eval-ledger-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ledger.jsonl");
        let _ = std::fs::remove_file(&path);
        let b = Budget::open(&path).unwrap();
        let t = b.reserve(0.1).unwrap();
        b.commit(
            t,
            Some(Entry {
                ts: 1,
                run: "r".into(),
                case: "c".into(),
                kind: "judge".into(),
                feature: "chat".into(),
                model: "claude-opus-5-5".into(),
                tokens: Tokens::default(),
                usd: 0.05,
            }),
        )
        .unwrap();
        let again = Budget::open(&path).unwrap();
        assert!((again.spent() - 0.05).abs() < 1e-9);
        assert!((again.left() - (CAP_USD - MARGIN_USD - 0.05)).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
