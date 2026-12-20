//! The Markdown report of a run, and the comparison of two runs.

use std::fmt::Write;

use crate::run::RunResult;

fn esc(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn quote(s: &str) -> String {
    s.lines()
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn markdown(r: &RunResult) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# AI eval run `{}`", r.run_id);
    let _ = writeln!(s);
    if !r.label.is_empty() {
        let _ = writeln!(s, "{}\n", r.label);
    }
    let _ = writeln!(
        s,
        "- Started: {}\n- Features ran on: `{}` ({}){}\n- Judge: `{}`\n- Cases: {}\n- Cost of this run: ${:.4} (features ${:.4}, judge ${:.4})\n- Ledger: ${:.4} spent before, ${:.4} after, of the ${:.2} cap (${:.2} kept as margin)",
        r.started,
        r.model,
        r.provider,
        if r.fake { " (fake transport: scripted answers, no real calls)" } else { "" },
        r.judge_model,
        r.cases.len(),
        r.usd_feature + r.usd_judge,
        r.usd_feature,
        r.usd_judge,
        r.spent_before,
        r.spent_after,
        r.cap,
        r.margin
    );
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "Score per case = 0.5 x deterministic checks passed + 0.5 x (judge overall - 1) / 4; 1.00 is perfect. \
         A case whose feature failed scores 0.\n"
    );
    let _ = writeln!(s, "## By feature\n");
    let _ = writeln!(
        s,
        "| Feature | Cases | Score | Checks | Judge (1-5) | Failed checks | Cost |\n|---|---:|---:|---:|---:|---|---:|"
    );
    for (f, x) in &r.features {
        let failed: Vec<String> = x
            .failed_checks
            .iter()
            .map(|(k, n)| format!("{k} x{n}"))
            .collect();
        let _ = writeln!(
            s,
            "| {f} | {} | {:.2} | {:.2} | {} | {} | ${:.3} |",
            x.cases,
            x.score,
            x.det,
            x.judge
                .map(|j| format!("{j:.2}"))
                .unwrap_or_else(|| "-".into()),
            esc(&failed.join(", ")),
            x.usd
        );
    }
    let _ = writeln!(s, "\n**Overall (mean of features): {:.2}**\n", r.overall);

    let _ = writeln!(s, "## Cases\n");
    let _ = writeln!(
        s,
        "| Case | Lang | Score | Checks | Judge | Requests | Tools | Cost | Problem |\n|---|---|---:|---:|---:|---:|---|---:|---|"
    );
    for c in &r.cases {
        let failed: Vec<String> = c
            .checks
            .iter()
            .filter(|x| !x.pass)
            .map(|x| x.name.clone())
            .collect();
        let problem = c.error.clone().unwrap_or_else(|| failed.join(", "));
        let _ = writeln!(
            s,
            "| {} | {} | {:.2} | {:.2} | {} | {} | {} | ${:.4} | {} |",
            c.id,
            c.lang,
            c.score,
            c.det_score,
            c.judge
                .as_ref()
                .map(|j| if j.error.is_some() {
                    "err".into()
                } else {
                    j.overall.to_string()
                })
                .unwrap_or_else(|| "-".into()),
            c.requests,
            esc(&c.tools_used.join(" ")),
            c.usd_feature + c.usd_judge,
            esc(&problem.chars().take(140).collect::<String>())
        );
    }

    let _ = writeln!(s, "\n## Details\n");
    for c in &r.cases {
        let _ = writeln!(s, "### {} ({}, {})\n", c.id, c.feature, c.lang);
        if !c.about.is_empty() {
            let _ = writeln!(s, "{}\n", c.about);
        }
        let _ = writeln!(s, "Input:\n\n{}\n", quote(&c.input));
        if let Some(e) = &c.error {
            let _ = writeln!(s, "Error: {e}\n");
        }
        if !c.answer.is_empty() {
            let _ = writeln!(s, "Answer:\n\n{}\n", quote(&c.answer));
        }
        let failed: Vec<String> = c
            .checks
            .iter()
            .filter(|x| !x.pass)
            .map(|x| format!("- {}: {}", x.name, x.detail))
            .collect();
        if !failed.is_empty() {
            let _ = writeln!(s, "Failed checks:\n\n{}\n", failed.join("\n"));
        }
        if let Some(j) = &c.judge {
            if let Some(e) = &j.error {
                let _ = writeln!(s, "Judge error: {e}\n");
            } else {
                let crit: Vec<String> = j
                    .criteria
                    .iter()
                    .map(|(n, sc, note)| format!("- {n}: {sc} ({})", note))
                    .collect();
                let _ = writeln!(s, "Judge: {}/5\n\n{}\n", j.overall, crit.join("\n"));
                if !j.issues.is_empty() {
                    let _ = writeln!(
                        s,
                        "Issues:\n\n{}\n",
                        j.issues
                            .iter()
                            .map(|i| format!("- {i}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                }
            }
        }
    }
    s
}

pub fn compare(a: &RunResult, b: &RunResult) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# AI eval: `{}` vs `{}`\n", a.run_id, b.run_id);
    let _ = writeln!(
        s,
        "- Before: `{}` on `{}` ({}), judge `{}`\n- After: `{}` on `{}` ({}), judge `{}`\n",
        a.run_id, a.model, a.label, a.judge_model, b.run_id, b.model, b.label, b.judge_model
    );
    let _ = writeln!(
        s,
        "| Feature | Before | After | Change | Judge before | Judge after | Checks before | Checks after |\n|---|---:|---:|---:|---:|---:|---:|---:|"
    );
    let mut feats: Vec<&String> = a.features.keys().chain(b.features.keys()).collect();
    feats.sort();
    feats.dedup();
    let j = |x: Option<f64>| x.map(|v| format!("{v:.2}")).unwrap_or_else(|| "-".into());
    for f in feats {
        let x = a.features.get(f);
        let y = b.features.get(f);
        let _ = writeln!(
            s,
            "| {f} | {} | {} | {} | {} | {} | {} | {} |",
            x.map(|v| format!("{:.2}", v.score))
                .unwrap_or_else(|| "-".into()),
            y.map(|v| format!("{:.2}", v.score))
                .unwrap_or_else(|| "-".into()),
            match (x, y) {
                (Some(x), Some(y)) => format!("{:+.2}", y.score - x.score),
                _ => "-".into(),
            },
            j(x.and_then(|v| v.judge)),
            j(y.and_then(|v| v.judge)),
            x.map(|v| format!("{:.2}", v.det))
                .unwrap_or_else(|| "-".into()),
            y.map(|v| format!("{:.2}", v.det))
                .unwrap_or_else(|| "-".into()),
        );
    }
    let _ = writeln!(s, "\nOverall: {:.2} -> {:.2}\n", a.overall, b.overall);
    let _ = writeln!(s, "## Cases that moved by 0.10 or more\n");
    for cb in &b.cases {
        if let Some(ca) = a.cases.iter().find(|c| c.id == cb.id) {
            if (cb.score - ca.score).abs() >= 0.1 {
                let _ = writeln!(s, "- {}: {:.2} -> {:.2}", cb.id, ca.score, cb.score);
            }
        }
    }
    s
}
