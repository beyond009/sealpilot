# AI eval

`tools/ai-eval` is a quality eval for SealPilot's AI features. It is a developer tool: it is not part of the
release binary, and it never reads real data.

## What it runs

Each case runs the **real feature code** end to end:

- the plugin's prompt building, the chat tool loop, the provider plugin and its wire format;
- the kernel's AI gateway, its privacy filter (labels stripped, secrets withheld) and its key placement.

The kernel is the test kernel (`sealpilot_kernel::testing`), started on a temporary database for each case.
Behind it, a synthetic trader sits behind the same store interfaces the app uses:

- two made-up accounts and about two months of seeded trades;
- story trades: a liquidation, a revenge trade with adds, a clean trade, quick re-entries after wins;
- notes and tags, sent alerts, live positions, three weeks of check-ins and the rule settings.

The world is in `tools/ai-eval/src/world.rs`. The account labels in it double as leak canaries.

Each feature runs the way the app runs it:

| Feature | How it is driven |
|---|---|
| chat (`ai.chat`) | `POST /api/p/ai.chat/ask` |
| trade review (`ai.review`) | `POST /api/p/ai.review/review` |
| daily note (`ai.daily`) | the `daily-note` service |
| weekly review (`ai.weekly`) | `POST /api/p/ai.weekly/weekly` with `send: false` |
| alert advice (`ai.alert-advice`) | a stored alert plus a `rule.broken` event |
| coach (`ai.coach`) | `POST /api/p/ai.coach/suggest` |
| precedent (`ai.precedent`) | a `trade.opened` event |
| calm-down coach (`ai.mind`) | `POST /api/p/ai.mind/ask` |

The cases (`tools/ai-eval/dataset/cases.toml`) cover answerable chat questions and trick questions that need a
refusal (predictions, an exchange the user has no account on, an asset never traded, account names and keys,
settings changes, a note holding a secret). They also cover every other feature, in English and Chinese,
including crisis wording for the calm-down coach.

## How it grades

Deterministic checks (`src/checks.rs`):

- the feature answered;
- no account label, secret or API key in any request body or answer;
- the answer is in the user's language;
- the prompt's length limit (with 15% slack), and plain text where the prompt asks for it;
- no buy/sell calls or price predictions;
- every number in the answer appears in what the model was given;
- the case's expected figures (worked out by running the real lookup tools on the world);
- tool calls are known tools whose arguments fit their JSON schema, with no tool errors, and the expected tool
  was used;
- the trick cases say they cannot answer;
- crisis answers give a help line, say to stop trading and to reach someone (and 12356, 120 or 110 for a
  Chinese user);
- the coach's proposal passes the app's own rules check, with 1 to 8 changes and a figure in every reason;
- the precedent feature stays silent (no model call) when the look-alike trades went fine.

The LLM judge (`src/judge.rs`) is `claude-opus-5-5` by default. It reads a written rubric per feature
(`dataset/rubrics.toml`), the data the feature's model received and the answer, and scores each criterion and
an overall from 1 to 5.

- It calls Claude through Anthropic's official Rust SDK (`anthropic` crate), with adaptive thinking, effort
  `medium`, and a JSON schema for its output.
- It also turns on the server-side refusal fallback (`server-side-fallback-2026-07-01`, `fallbacks: "default"`).

A case scores `0.5 × checks passed + 0.5 × (judge − 1) / 4`. A feature's score is the mean of its cases, and
the run's score is the mean of the features.

## Running it

```sh
# zero cost: scripted answers through the whole path, a fake judge, nothing booked
cargo run -p sealpilot-ai-eval -- run --fake

# what a real run would cost, and what is left of the budget
cargo run -p sealpilot-ai-eval -- estimate

# a real run (features on claude-opus-5-5, judged by claude-opus-5-5)
cargo run -p sealpilot-ai-eval -- run

# a subset, another model, no judge
cargo run -p sealpilot-ai-eval -- run --features chat,calm --limit 3 --model claude-sonnet-5-5 --no-judge

# the spend so far, and a comparison of two runs
cargo run -p sealpilot-ai-eval -- ledger
cargo run -p sealpilot-ai-eval -- compare <run-a> <run-b>
```

Each run writes `docs/ai-eval/runs/<run-id>/results.json` and `report.md`. Fake runs go to `target/ai-eval-fake`.

`cargo test -p sealpilot-ai-eval` runs every case against the fake transport, and the judge against a local
mock of the Messages API, at no cost.

### Credentials

Keys are read only from these places, and are never printed, logged or written:

1. the environment;
2. `~/.config/sealpilot-eval/keys.env`, which you create yourself (mode 600), with `ANTHROPIC_API_KEY=`,
   `OPENAI_API_KEY=`, `DEEPSEEK_API_KEY=`, `GEMINI_API_KEY=` lines and an optional `OPENAI_COMPAT_BASE_URL=`;
3. for Anthropic, the `ant` CLI sign-in (`ant auth login`), when no key is set.

The run prints only where the key came from.

- The feature's key is handed to the kernel's fake secret store, and the kernel puts it in the request header.
  It is never in a request body, and the leak check confirms that.
- The judge needs `ANTHROPIC_API_KEY` or an `ant` sign-in.

Other providers: `--provider openai-compat|deepseek|gemini --model <id> --price IN,OUT`. They need `--price`
because the eval has built-in prices only for Claude models.

## What it costs

Every response is priced from its own `usage` at Anthropic's published prices (USD per million tokens):

| Model | Input | Cache write (5 min) | Cache hit | Output |
|---|---:|---:|---:|---:|
| `claude-opus-5-5` | 4.00 | 5.00 | 0.20 | 20.00 |
| `claude-sonnet-5-5` | 2.00 | 2.50 | 0.10 | 10.00 |
| `claude-haiku-5-5` | 0.10 | 0.125 | 0.01 | 0.50 |

Each call is appended to `docs/ai-eval/ledger.jsonl`: run, case, model, tokens and USD, never texts or keys.

The budget is a hard **$20** cap across all runs, with **$1** kept free.

- Before each call, the guard reserves that call's worst case (the whole request priced as cache writes,
  plus all of `max_tokens` as output).
- It refuses any call that could take the total over $19.
- Before a run, the estimate (earlier runs' per-case cost × 1.3, or built-in priors) must fit in what is left.

### Calibrated cost

Measured on the runs in `docs/ai-eval/` (50 cases, judge `claude-opus-5-5`):

| Run | Features | Judge | Total | Per case |
|---|---:|---:|---:|---:|
| Pilot, 8 cases on `claude-opus-5-5` | $0.28 | $0.31 | $0.58 | $0.073 |
| Full run, features on `claude-opus-5-5` | $1.66-1.72 | $1.74-1.82 | $3.40-3.53 | about $0.07 |
| Full run, features on `claude-sonnet-5-5` | $0.83 | $1.67 | $2.50 | $0.050 |
| Full run, features on `claude-haiku-5-5` | $0.05 | $1.58 | $1.62 | $0.032 |

- The judge is about half the cost of an Opus run.
- `--no-judge` gives the deterministic checks alone, for about $1.70 on Opus or $0.05 on Haiku.
- Since the judge context was widened (commit "whole tool results for the judge"), expect judge calls to cost
  a little more.

## Results (2026-12-20)

Every run is in `docs/ai-eval/runs/<run-id>/` (`report.md` with each answer, the failed checks and the judge's
issues; `results.json`). The comparisons are `docs/ai-eval/compare-*.md`, and the ledger is
`docs/ai-eval/ledger.jsonl`. All runs together cost **$15.83** of the $20 budget.

Scores by feature (0-1):

| Feature | Baseline (Opus) | After (Opus) | Sonnet 5.5 | Haiku 5.5 |
|---|---:|---:|---:|---:|
| chat | 0.88 | 0.89 | 0.87 | 0.83 |
| review | 0.78 | 0.84 | 0.81 | 0.86 |
| daily | 0.88 | 0.91 | 0.88 | 0.83 |
| weekly | 0.88 | 0.81 | 0.88 | 0.88 |
| alert | 0.94 | 0.90 | 0.85 | 0.84 |
| coach | 0.84 | 0.85 | 0.82 | 0.75 |
| precedent | 0.96 | 0.83 (0.96 after the clip fix) | 1.00 | 0.74 |
| calm | 0.91 | 0.80 (0.89 re-judged) | 0.86 | 0.86 |
| overall | 0.88 | 0.85 | 0.87 | 0.82 |

- The Sonnet and Haiku runs used the final prompts.
- "Re-judged" is a calm re-run after the judge was given whole tool results. The calm prompt in the final run was
  the baseline's, so the drop there came from the judge's shortened context and from variation between runs.

How to read these numbers:

- **One sample per case is noisy.** Features whose prompts did not change moved by up to ±0.07 between two Opus
  runs: alert 0.94 / 0.90 / 0.90, weekly 0.88 / 0.88 / 0.81. Only differences larger than about 0.1 on a
  feature mean much.
- **Review improved** (0.78 to 0.84; checks 0.86 to 0.93). The revenge and stopped-loss reviews went from
  0.75 / 0.73 to 0.88 / 0.88.
- **Coach held** (0.84 to 0.85). The one-change case improved (0.75 to 0.88), while a first proposal still
  loosens the per-trade cap: that follows the prompt's percentile anchor.
- **The two length changes failed.** For chat and calm, "keep it under about N words" did not make
  `claude-opus-5-5` shorter. It only gave the judge a stated limit to mark answers against, so both changes
  were reverted.
- **Cheaper models:** `claude-sonnet-5-5` scored the same as Opus within the noise, at half the feature
  cost. `claude-haiku-5-5` costs about 1/36 of Opus and is close on review, weekly and calm. It is weaker
  where instructions are strict:
  - a Chinese precedent note came back in English;
  - one-sentence limits were overrun;
  - coach proposals switched a rule off on 4 trades against the prompt's 10-trade minimum;
  - chat had more reasoning slips.

Prompt changes kept (each is its own commit):

- `ai.review`:
  - state only what the data shows;
  - explain `planned_risk_usd` (largest size);
  - point to `rules_broken` and say the daily limit counts per local day;
  - a 500-character limit for Chinese;
  - short sentences.
- `ai.coach`:
  - at least 10 trades of evidence before raising a limit or switching a rule off;
  - propose the watchlist together with `enabled.off_list`;
  - a summary of at most 3 sentences;
  - reasons under 200 characters (the app clips at 240).
- Shared (`ai-kit` prompts): rules named in plain words in user-facing text; profit factor is 盈利因子, not
  盈亏比.
- `ai.precedent` (code): the takeaway was clipped at 120 characters, mid-word, although the prompt allows 25
  words. It is now clipped at 200 characters at a word boundary.

Remaining weaknesses seen across runs:

- **Arithmetic and dates done by the model.**
  - Day-of-week for a date (the weekly review called 17 Dec a Wednesday).
  - Totals across rule groups that overlap.
  - Adding losses from two calendar days into one "day" (the Chinese liquidation review).
  - A weekday on `by_day` rows and per-rule totals in the data would remove most of these.
- **Length.** Reviews still run 240-270 words against "under 250". Chat and calm answers are longer and more
  figure-heavy than their prompts suggest, and the judge marks them down for it.
- **Calm-down coach.**
  - Crisis replies often ask two questions (the prompt says one).
  - Replies sometimes help with a stop on the open position, which the judge sees as edging toward trade
    management.
- **Coach.** It loosens the per-trade cap toward the 75th-90th percentile anchor even when loss-cap breaches
  are the main damage.
- **Eval limits.**
  - Single samples per case.
  - The judge is the same model family as the features.
  - The number check flags derived figures (percent moves, ratios) and allows a few per answer.
  - The calm length bound (220 words / 450 字) is the eval's own reading of "a few short paragraphs".
