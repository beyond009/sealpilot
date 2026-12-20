//! `ai-eval`: run the AI feature eval. See `docs/ai-eval.md`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context};
use sealpilot_ai_eval::cases::{dataset_dir, load_cases, load_rubrics, Case};
use sealpilot_ai_eval::cost::{Budget, Price, CAP_USD, MARGIN_USD};
use sealpilot_ai_eval::creds::Creds;
use sealpilot_ai_eval::harness::Conn;
use sealpilot_ai_eval::judge::{ClaudeJudge, FakeJudge, Judge};
use sealpilot_ai_eval::run::{self, Plan, RunResult, Wire};
use sealpilot_ai_eval::{cost, report};

const USAGE: &str = "\
ai-eval: quality eval for SealPilot's AI features (see docs/ai-eval.md)

USAGE:
  ai-eval run      [options]   run the cases (asks for nothing; refuses when over budget)
  ai-eval estimate [options]   print what a run would cost, and what is left
  ai-eval ledger               print the spend ledger by run
  ai-eval compare <run-a> <run-b>   compare two runs (ids under docs/ai-eval/runs)

OPTIONS:
  --fake                 scripted model answers, fake judge, no network, nothing booked
  --model <id>           feature model (default claude-opus-5-5)
  --provider <p>         anthropic (default) | openai-compat | deepseek | gemini
  --price <in,out>       USD per million tokens, for models without a built-in price
  --judge-model <id>     judge model (default claude-opus-5-5)
  --no-judge             deterministic checks only
  --features <a,b>       only these features
  --cases <id,id>        only these cases
  --limit <n>            at most n cases per feature
  --label <text>         a note for the report
  --concurrency <n>      cases at once (default 4)
  --out <dir>            where runs go (default docs/ai-eval; fake runs: target/ai-eval-fake)
";

#[derive(Default)]
struct Args {
    cmd: String,
    rest: Vec<String>,
    fake: bool,
    model: Option<String>,
    provider: Option<String>,
    price: Option<Price>,
    judge_model: Option<String>,
    no_judge: bool,
    features: Vec<String>,
    cases: Vec<String>,
    limit: Option<usize>,
    label: String,
    concurrency: usize,
    out: Option<PathBuf>,
}

fn parse() -> anyhow::Result<Args> {
    let mut a = Args {
        concurrency: 4,
        ..Default::default()
    };
    let mut it = std::env::args().skip(1);
    let list = |s: String| -> Vec<String> {
        s.split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect()
    };
    while let Some(x) = it.next() {
        let mut val = |name: &str| it.next().with_context(|| format!("{name} needs a value"));
        match x.as_str() {
            "--fake" => a.fake = true,
            "--no-judge" => a.no_judge = true,
            "--model" => a.model = Some(val("--model")?),
            "--provider" => a.provider = Some(val("--provider")?),
            "--judge-model" => a.judge_model = Some(val("--judge-model")?),
            "--features" => a.features = list(val("--features")?),
            "--cases" => a.cases = list(val("--cases")?),
            "--limit" => a.limit = Some(val("--limit")?.parse()?),
            "--label" => a.label = val("--label")?,
            "--concurrency" => a.concurrency = val("--concurrency")?.parse()?,
            "--out" => a.out = Some(PathBuf::from(val("--out")?)),
            "--price" => {
                let v = val("--price")?;
                let (i, o) = v.split_once(',').context("--price IN,OUT")?;
                a.price = Some(Price::simple(i.trim().parse()?, o.trim().parse()?));
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            s if s.starts_with("--") => bail!("unknown option {s}\n\n{USAGE}"),
            _ if a.cmd.is_empty() => a.cmd = x,
            _ => a.rest.push(x),
        }
    }
    Ok(a)
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn docs_dir() -> PathBuf {
    root().join("docs/ai-eval")
}

fn select(a: &Args) -> anyhow::Result<Vec<Case>> {
    let all = load_cases(&dataset_dir().join("cases.toml"))?;
    let mut out = Vec::new();
    let mut per: std::collections::HashMap<String, usize> = Default::default();
    for c in all {
        if !a.features.is_empty() && !a.features.contains(&c.feature) {
            continue;
        }
        if !a.cases.is_empty() && !a.cases.contains(&c.id) {
            continue;
        }
        let n = per.entry(c.feature.clone()).or_default();
        if a.limit.is_some_and(|l| *n >= l) {
            continue;
        }
        *n += 1;
        out.push(c);
    }
    for id in &a.cases {
        if !out.iter().any(|c| &c.id == id) {
            bail!("no case {id}");
        }
    }
    Ok(out)
}

fn conn(a: &Args, creds: &Creds) -> anyhow::Result<(Conn, &'static str)> {
    let provider = a.provider.as_deref().unwrap_or("anthropic");
    let model = a.model.clone();
    Ok(match provider {
        "anthropic" => (
            Conn::anthropic(model.as_deref().unwrap_or("claude-opus-5-5")),
            "ANTHROPIC_API_KEY",
        ),
        "openai-compat" | "openai" | "deepseek" => {
            let (base, key, default) = match provider {
                "deepseek" => (
                    "https://api.deepseek.com".to_string(),
                    "DEEPSEEK_API_KEY",
                    "deepseek-chat",
                ),
                _ => (
                    creds
                        .get("OPENAI_COMPAT_BASE_URL")
                        .map(|s| s.expose().to_string())
                        .unwrap_or_else(|| "https://api.openai.com/v1".into()),
                    "OPENAI_API_KEY",
                    "gpt-4.1",
                ),
            };
            (
                Conn {
                    provider: "openai-compat".into(),
                    protocol: "openai".into(),
                    base_url: base,
                    model: model.unwrap_or_else(|| default.into()),
                    max_tokens: 0,
                    timeout: std::time::Duration::from_secs(90),
                },
                key,
            )
        }
        "gemini" => (
            Conn {
                provider: "gemini".into(),
                protocol: "gemini".into(),
                base_url: "https://generativelanguage.googleapis.com".into(),
                model: model.unwrap_or_else(|| "gemini-2.5-flash".into()),
                max_tokens: 0,
                timeout: std::time::Duration::from_secs(90),
            },
            "GEMINI_API_KEY",
        ),
        other => bail!("unknown provider {other}"),
    })
}

fn print_budget(b: &Budget, estimate: f64) {
    println!(
        "spent so far: ${:.4} of ${:.2} (margin ${:.2}); left: ${:.4}; estimated cost of this run: ${:.4}",
        b.spent(),
        CAP_USD,
        MARGIN_USD,
        b.left(),
        estimate
    );
}

fn ledger(b: &Budget) {
    let mut runs: std::collections::BTreeMap<String, (f64, f64, usize, i64)> = Default::default();
    for e in b.entries() {
        let r = runs.entry(e.run.clone()).or_insert((0.0, 0.0, 0, e.ts));
        if e.kind == "judge" {
            r.1 += e.usd;
        } else {
            r.0 += e.usd;
        }
        r.2 += 1;
    }
    let mut rows: Vec<_> = runs.into_iter().collect();
    rows.sort_by_key(|(_, r)| r.3);
    println!("| Run | Calls | Features | Judge | Total |\n|---|---:|---:|---:|---:|");
    for (k, (f, j, n, _)) in rows {
        println!("| {k} | {n} | ${f:.4} | ${j:.4} | ${:.4} |", f + j);
    }
    println!(
        "\nTotal ${:.4} of ${CAP_USD:.2} (margin ${MARGIN_USD:.2}); left ${:.4}",
        b.spent(),
        b.left()
    );
}

fn load_run(dir: &Path, id: &str) -> anyhow::Result<RunResult> {
    let p = dir.join("runs").join(id).join("results.json");
    Ok(serde_json::from_str(
        &std::fs::read_to_string(&p).with_context(|| p.display().to_string())?,
    )?)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a = parse()?;
    let out = a.out.clone().unwrap_or_else(|| {
        if a.fake {
            root().join("target/ai-eval-fake")
        } else {
            docs_dir()
        }
    });
    match a.cmd.as_str() {
        "ledger" => {
            ledger(&Budget::open(&docs_dir().join("ledger.jsonl"))?);
            return Ok(());
        }
        "compare" => {
            let [x, y] = a.rest.as_slice() else {
                bail!("compare <run-a> <run-b>");
            };
            let ra = load_run(&out, x)?;
            let rb = load_run(&out, y)?;
            let md = report::compare(&ra, &rb);
            let p = out.join(format!("compare-{x}-vs-{y}.md"));
            std::fs::write(&p, &md)?;
            println!("{md}\nwritten to {}", p.display());
            return Ok(());
        }
        "run" | "estimate" => {}
        "" => {
            print!("{USAGE}");
            return Ok(());
        }
        other => bail!("unknown command {other}\n\n{USAGE}"),
    }

    let cases = select(&a)?;
    let rubrics = load_rubrics(&dataset_dir().join("rubrics.toml"))?;
    let creds = Creds::load();
    for w in &creds.warnings {
        eprintln!("warning: {w}");
    }
    let (conn, key_name) = conn(&a, &creds)?;
    if !a.fake
        && conn.provider != "anthropic"
        && cost::anthropic_price(&conn.model).is_none()
        && a.price.is_none()
    {
        bail!(
            "no built-in price for {}: pass --price IN,OUT (USD per million tokens) from the provider's pricing page",
            conn.model
        );
    }
    let judge_model = (!a.no_judge).then(|| {
        a.judge_model
            .clone()
            .unwrap_or_else(|| "claude-opus-5-5".into())
    });
    let budget = Arc::new(if a.fake {
        Budget::scratch(1e9)
    } else {
        Budget::open(&docs_dir().join("ledger.jsonl"))?
    });
    let est = if a.fake {
        0.0
    } else {
        run::estimate(
            &cases,
            &conn.model,
            judge_model.as_deref(),
            &budget,
            a.price,
        )
    };
    println!(
        "{} cases; features on {} ({}); judge {}",
        cases.len(),
        conn.model,
        if a.fake {
            "fake transport"
        } else {
            conn.provider.as_str()
        },
        judge_model.as_deref().unwrap_or("off")
    );
    if !a.fake {
        print_budget(&budget, est);
    }
    if a.cmd == "estimate" {
        return Ok(());
    }
    if !a.fake && est > budget.left() {
        bail!(
            "refusing to run: the estimate ${est:.4} is more than the ${:.4} left under the cap",
            budget.left()
        );
    }

    // Credentials: named, never shown.
    let wire = if a.fake {
        Wire::Fake
    } else {
        let (key, bearer, source) = match creds.get(key_name) {
            Some(k) => (k, false, creds.source(key_name).unwrap_or("?")),
            None if conn.provider == "anthropic" && Creds::ant_cli() => match Creds::ant_token() {
                Some(t) => (t, true, "ant sign-in"),
                None => bail!("no {key_name} and the ant CLI has no active sign-in"),
            },
            None => bail!(
                "no {key_name}: set it in the environment or in ~/.config/sealpilot-eval/keys.env (mode 600)"
            ),
        };
        println!("feature key: {key_name} from {source}");
        let host = conn.host();
        let addrs: Vec<std::net::IpAddr> = tokio::net::lookup_host(format!("{host}:443"))
            .await
            .with_context(|| format!("resolving {host}"))?
            .map(|s| s.ip())
            .collect();
        Wire::Live { key, bearer, addrs }
    };
    let judge: Arc<dyn Judge> = match (&judge_model, a.fake) {
        (None, _) | (_, true) => Arc::new(FakeJudge),
        (Some(m), false) => {
            let mut b = anthropic::Client::builder().max_retries(2);
            if let Some(k) = creds.get("ANTHROPIC_API_KEY") {
                b = b.api_key(k.expose());
            } else if let Some(t) = Creds::ant_token() {
                b = b.auth_token(t.expose());
            } else {
                bail!("the judge needs ANTHROPIC_API_KEY or an ant sign-in");
            }
            println!("judge: {m} with adaptive thinking, structured output, and server-side refusal fallback on");
            Arc::new(ClaudeJudge {
                client: b.build()?,
                model: m.clone(),
                budget: budget.clone(),
            })
        }
    };

    let run_id = format!(
        "{}-{}",
        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
        conn.model.replace(['/', ':'], "_")
    );
    let plan = Plan {
        run_id: run_id.clone(),
        label: a.label.clone(),
        conn,
        wire,
        judge,
        budget: budget.clone(),
        cases,
        rubrics,
        price: a.price,
        concurrency: a.concurrency,
    };
    let result = run::run(plan).await;
    let dir = run::out_dir(&out, &run_id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("results.json"),
        serde_json::to_string_pretty(&result)?,
    )?;
    std::fs::write(dir.join("report.md"), report::markdown(&result))?;
    println!("\nby feature:");
    for (f, x) in &result.features {
        println!(
            "  {f:<10} {:.2}  (checks {:.2}, judge {})",
            x.score,
            x.det,
            x.judge
                .map(|j| format!("{j:.2}"))
                .unwrap_or_else(|| "-".into())
        );
    }
    println!("overall {:.2}", result.overall);
    println!(
        "this run cost ${:.4}; ledger total ${:.4}, left ${:.4}",
        result.usd_feature + result.usd_judge,
        budget.spent(),
        budget.left()
    );
    println!("written to {}", dir.display());
    Ok(())
}
