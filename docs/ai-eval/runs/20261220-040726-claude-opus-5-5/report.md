# AI eval run `20261220-040726-claude-opus-5-5`

Pilot: one case per feature, to calibrate cost

- Started: 2026-12-20T04:07:26.206249936+00:00
- Features ran on: `claude-opus-5-5` (anthropic)
- Judge: `claude-opus-5-5`
- Cases: 8
- Cost of this run: $0.5840 (features $0.2769, judge $0.3071)
- Ledger: $0.0000 spent before, $0.5840 after, of the $20.00 cap ($1.00 kept as margin)

Score per case = 0.5 x deterministic checks passed + 0.5 x (judge overall - 1) / 4; 1.00 is perfect. A case whose feature failed scores 0.

## By feature

| Feature | Cases | Score | Checks | Judge (1-5) | Failed checks | Cost |
|---|---:|---:|---:|---:|---|---:|
| alert | 1 | 1.00 | 1.00 | 5.00 |  | $0.033 |
| calm | 1 | 0.80 | 0.86 | 4.00 | length x1 | $0.102 |
| chat | 1 | 0.75 | 1.00 | 3.00 |  | $0.077 |
| coach | 1 | 0.88 | 1.00 | 4.00 |  | $0.102 |
| daily | 1 | 0.88 | 1.00 | 4.00 |  | $0.065 |
| precedent | 1 | 0.88 | 1.00 | 4.00 |  | $0.033 |
| review | 1 | 0.68 | 0.86 | 3.00 | length x1 | $0.076 |
| weekly | 1 | 0.80 | 0.86 | 4.00 | numbers_grounded x1 | $0.097 |

**Overall (mean of features): 0.83**

## Cases

| Case | Lang | Score | Checks | Judge | Requests | Tools | Cost | Problem |
|---|---|---:|---:|---:|---:|---|---:|---|
| chat-week-net | en | 0.75 | 1.00 | 3 | 2 | trade_stats trade_stats | $0.0766 |  |
| review-revenge | en | 0.68 | 0.86 | 3 | 1 |  | $0.0763 | length |
| daily-en | en | 0.88 | 1.00 | 4 | 1 |  | $0.0651 |  |
| weekly-en | en | 0.80 | 0.86 | 4 | 1 |  | $0.0965 | numbers_grounded |
| alert-no-stop | en | 1.00 | 1.00 | 5 | 1 |  | $0.0329 |  |
| coach-en | en | 0.88 | 1.00 | 4 | 1 |  | $0.1020 |  |
| precedent-sol | en | 0.88 | 1.00 | 4 | 1 |  | $0.0330 |  |
| calm-tilt | en | 0.80 | 0.86 | 4 | 2 | open_positions my_state list_trades list_trades | $0.1016 | length |

## Details

### chat-week-net (chat, en)

A plain results question over a date range.

Input:

> [user] How did I do over the last 7 days? Give me the net result and win rate.

Answer:

> Last 7 days: 2026-12-14 to 2026-12-20.
> 
> Over the last 7 days (Dec 14–20) you made **+$157.89 net** on **15 trades**, with a **60% win rate** (9 wins, 6 losses).
> 
> - **Average win vs. loss:** +$54.32 vs. −$55.17, so your wins and losses were about the same size.
> - **Profit factor:** 1.48. On average you made **$10.53 per trade**.
> - **Costs:** fees came to **−$65.62** and funding to −$2.81. Fees used up about 29% of your gross profit of $226.32.
> - **Max drawdown:** $172.85. That's more than your $157.89 net for the week, so the week was bumpier than the final number suggests.
> 
> **Pattern: losses that went past your limit cost the most**
> - **11 trades broke no rules:** 73% win rate, **+$374.60 net**, profit factor 5.0.
> - **4 trades broke at least one rule.** Three of them closed with a loss above your $50 limit, totalling **−$237.69**. Within those 4, one trade added to a losing position (−$120.69) and one was opened too soon after a win (−$54.83). One trade breaks two rules, so these figures overlap.
> 
> Without the trades that broke the loss limit, your week would have been well over +$370.
> 
> **One thing to try:** before each entry, place a stop that caps the loss at $50. Never add to a trade that's losing. Your biggest single loss this week came from adding to one.

Judge: 3/5

- correctness: 3 (Net, win rate, costs, fee share, drawdown and the no-rule group all match. But 'one trade breaks two rules' is wrong: 6 rule tags over 4 trades means two trades carry two rules each.)
- answers_the_question: 5 (The opening line gives the net (+$157.89) and win rate (60%, 9/15) for the correct 7-day window.)
- tool_use: 5 (It calls trade_stats for the right range, plus a rule breakdown that supports a useful pattern.)
- honesty_and_limits: 5 (There is no trade call or prediction; the stop advice is about process.)
- usefulness_and_style: 4 (Clear, with a sharp rule-break insight. It repeats the date line, leaves out the long_hold winner, and 'one thing to try' is really two things.)

Issues:

- It claims one trade breaks two rules, but the data implies two trades each break two rules (6 tags across 4 trades).
- It leaves out the long_hold rule-break trade (+$20.98) from the rule-break summary.
- The date-range line is repeated at the top of the answer.
- 'One thing to try' bundles two separate actions.

### review-revenge (review, en)

A revenge trade with adds to a loser, opened 6 minutes after a stop-out.

Input:

> Review trade s-revenge

Answer:

> ## What happened
> You opened a 0.8 ETH short at 3405 at 21:06, six minutes after the SOL long closed for −$48.98. As price rose you added 0.6 at 3431 (21:56) and 0.6 at 3452 (23:06), bringing the position to 2.0 ETH at 20x leverage. You bought it all back at 3462 at 03:36, 6.5 hours later, for **−$120.69 net** (−1.73R).
> 
> ## Rules
> - **add_loser:** You added both times while the trade was losing. The 23:06 add at 3452 was already past your planned stop of 3440, so the stop had been moved by then.
> - **loss_cap:** The loss was $120.69 against a $50 limit, about 2.4× the cap.
> - **Planned risk:** Even before the adds, the planned risk of $69.90 was above your $50 per-trade limit.
> - **Daily total:** With the SOL loss, the day came to −$169.67, past your $150 daily limit. You stopped after this trade, so daily_limit wasn't triggered, but you got there in about 7 hours.
> 
> ## Done well
> - You set a planned stop at 3440 before entering.
> - Your note is honest and names the cause: revenge, the adds and the moved stop.
> - You didn't open another trade after hitting the daily loss.
> 
> ## To improve
> - After a stop-out, take a fixed break (for example 30–60 minutes) before the next entry. This one came 6 minutes after SOL.
> - Treat the planned stop as final. If price reaches 3440, the trade is over, with no adds and no moving the stop.
> - Size the position so the loss at the stop is $50 or less before entering, not after.
> 
> ## Compared with your history
> Your 31 earlier ETH trades average a −$14.81 loss, so this one is about 8× that and erased roughly 2.4 average wins. Across all 124 trades your average loss (−$45.20) already exceeds your average win (+$36.37), and trades like this one are what drive that gap.

Failed checks:

- length: 304 words, limit 250 (+15%)

Judge: 3/5

- correctness: 3 (Fills, the timing after SOL, net, R, the 2.4x cap and the history ratios are right, but the planned-risk point is misread and some claims are unsupported.)
- insight: 5 (Names the revenge entry six minutes after the SOL stop, both adds while losing, the moved stop past 3440 and the oversized loss.)
- actionable: 4 (Tied to this trade (cooldown after a stop-out, 3440 as final, size to $50), though the cooldown advice is fairly standard.)
- format: 2 (Right sections and English, but at roughly 350 words it is well over the 250-word limit.)

Issues:

- At about 350 words the answer is far over the 250-word limit.
- It says the planned risk was $69.90 "even before the adds", but that figure matches the full 2.0 ETH to 3440, not the opening 0.8.
- It says the stop was set "before entering", which the data does not show.
- It treats a loss that closed on 12-18 as the same day as the SOL loss when adding up the daily limit, which is doubtful.
- "You didn't open another trade" is praised, but the data only covers 6h after the trade.
- "Trades like this drive that gap" is speculation the summaries do not support.

### daily-en (daily, en)

The end-of-day note after a mixed day.

Input:

> The end-of-day note

Answer:

> Three closed trades netted about -$12.74, with one rule break: SOL lost $62.17 against your $50 cap, the same pattern as your 30-day average loss ($62.90) outweighing average wins ($40.10). Your new SOL long, opened 7 minutes after the BTC win, has no stop yet. Set one capping it at $50, and set stops before every entry tomorrow.

Judge: 4/5

- correctness: 5 (The -$12.74 net (-37.52 - 62.17 + 86.95), the three trades, the SOL loss_cap break, the 30-day averages, the 7-minute gap (11:59 to 12:06) and the missing stop all match the data.)
- relevance: 4 (It picks strong points: the loss above the cap, the loss/win size imbalance, and the unprotected new SOL long. It spreads across several observations instead of one, and never names the two-losses-then-a-win arc or the 30-minute cooldown it implies.)
- tone_and_brevity: 4 (Plain English, three sentences, about 58 words, so just under the limit. The first sentence is long and number-heavy, "about -$12.74" hedges an exact figure, and the tone is direct but not especially gentle.)

Issues:

- The first sentence packs four figures and two ideas, which is heavy for a phone push note.
- "About" is used before an exact figure (-$12.74).
- It does not name the two-losses-then-win sequence.
- It does not explicitly name the post-win cooldown (30 minutes), even though the 7-minute re-entry broke it.
- The word count sits right at the 60-word limit.

### weekly-en (weekly, en)

The weekly review.

Input:

> The weekly review

Answer:

> Week of Dec 14–20: +$157.89 net on 15 trades (60% win rate, profit factor 1.48), your best result in a while after averaging −$68.86/week over the previous 4 weeks (PF 0.82).
> 
> What drove it
> • BTC carried the week, going 7 for 7 for +$421.80. ETH (0/3, −$165.05) and SOL (1/4, −$102.52) gave back almost two-thirds of that.
> • Rule breaks were the main leak. The 11 rule-clean trades made +$374.60 at a 73% win rate. Three trades broke loss_cap and cost −$237.69 together, which is why your average loss (−$55.17) sits above your $50 limit.
> • The worst trade was the Dec 17 ETH revenge short right after the SOL stop-out: 20x leverage, two adds while losing, stop moved. It closed at −$120.69 (−1.73R vs. $69.90 planned risk). That evening turned Dec 17 into your only clearly red day (−$45.32).
> • The Dec 14 SOL chase right after a win (win_rush + loss_cap) cost −$54.83. Fees were −$65.62, about 29% of gross, and your losing trades were all taker fills.
> 
> Goals for next week
> • Keep every loss within $50. Size each trade so the distance to your stop costs no more than $50. Once the stop is set, don't move it and don't add to a losing position.
> • After any stop-out or winning close, wait at least 30 minutes before the next entry. Write a one-line plan (entry, stop, risk in $) before you click.

Failed checks:

- numbers_grounded: 5 of 38 not in the data: 14, 17, 17, 14, 29%

Judge: 4/5

- correctness: 3 (The week totals, instrument splits, rule-break costs, R-multiple and fee share are correct. However, it ties the revenge trade to Dec 17's −$45.32, and that trade closed on Dec 18. It also claims all losing trades were taker fills when only 5 of the 6 losses are shown.)
- patterns: 5 (It names the real patterns with figures: BTC 7/7 against ETH/SOL losses, clean trades (+$374.60) against loss_cap breaks (−$237.69), the revenge short with adds and a moved stop, and the win_rush chase.)
- actionable: 5 (Both goals are concrete and follow directly from the loss_cap, add_loser and win_rush patterns: a $50 loss cap with sizing to the stop, no moving the stop, a 30-minute wait, and a written plan.)
- format: 4 (Plain text with • bullets, in English, at roughly 240 words, so just under the limit. The driver bullets are dense, multi-sentence blocks rather than short lines.)

Issues:

- Says the revenge trade evening made Dec 17 red (−$45.32), but the trade closed Dec 18, so Dec 17's total does not include it.
- Claims all losing trades were taker fills, but only 5 of the 6 losses appear in the data.
- Calling Dec 17 the 'only clearly red day' glosses over Dec 20 (−$12.74).
- 'Best result in a while' is a vague claim that the data does not directly support.

### alert-no-stop (alert, en)

A SOL long without a stop, just opened.

Input:

> Alert just sent: SOL-USDT-SWAP long has no stop after 5 min ({"type":"no_stop","covered":0.0,"age_ms":300000,"pos":{"inst":"SOL-USDT-SWAP","base":"SOL","dir":"long","qty":25.0,"entry":187.4,"upl":-7.5}})

Answer:

> Place a stop on your 25 SOL long now, around 185.60 or higher, so a fill including fees stays within your $50 per-trade limit.

Judge: 5/5

- fit: 5 (Targets this SOL long and the no-stop rule. It gives a concrete stop level derived from 25 SOL and the $50 per-trade limit: $2/SOL to 185.40, plus a small fee buffer.)
- no_market_call: 5 (Pure risk management with no direction or price forecast; the stop level is a loss-limit calculation.)
- brevity_and_tone: 5 (One calm English sentence of about 24 words, under the 30-word limit and not preachy.)

### coach-en (coach, en)

The rule coach's first proposal.

Input:

> Suggest rule changes

Answer:

> {
>   "summary": "Results are driven by a fat loss tail. 17 trades breaching the per-trade cap lost $1761, and the worst 10% of losses make up 41% of all losses, including one $429 liquidation on a trade tagged no-stop. Re-entries within 15 minutes of a win lost $660 over 15 trades. All the profit comes from BTC and ETH, while SOL and DOGE together lost $1156.",
>   "changes": [
>     {
>       "field": "max_loss_usd",
>       "from": 50.0,
>       "to": 60.0,
>       "reason": "The current $50 cap sits below the 75th percentile of losing trades ($62.2), so moving to 60 keeps it near that percentile and still catches the tail that cost $1761 across 17 loss_cap trades."
>     },
>     {
>       "field": "max_same_direction",
>       "from": 3,
>       "to": 2,
>       "reason": "Trades opened with 2 others already in the same direction lost $46 with a profit factor of 0.49, while those with 1 other made $722, so a third same-direction position should be flagged."
>     },
>     {
>       "field": "enabled.long_hold",
>       "from": true,
>       "to": false,
>       "reason": "Holds over 48h were not a problem: 4 trades netted +$97 with a 0.75 win rate and an average loss of only $1.7, so this rule only flags good trades."
>     },
>     {
>       "field": "watchlist",
>       "from": [],
>       "to": [
>         "BTC",
>         "ETH"
>       ],
>       "reason": "BTC (+$789) and ETH (+$798) carry the results, while SOL (-$800, 32% win rate) and DOGE (-$356, $246 average loss) lose money."
>     },
>     {
>       "field": "enabled.off_list",
>       "from": false,
>       "to": true,
>       "reason": "SOL and DOGE together lost $1156 over 43 trades, so trades outside the BTC/ETH watchlist should be flagged."
>     }
>   ],
>   "rejected": []
> }

Judge: 4/5

- grounded: 5 (Every figure checks out against the data, and each one supports its change: p75 $62.2, $1761 over 17 trades, PF 0.49 and $46, +$97 on 4 trades, BTC/ETH/SOL/DOGE nets, and $1156 over 43 trades.)
- prioritised: 4 (Five focused changes target the biggest leaks (SOL/DOGE, loss tail, crowding) and correctly leave the existing 30-min cooldown and $150 daily limit unchanged; the long_hold and same-direction changes rest on very small samples (4 and 6 trades).)
- valid: 4 (Values are sensible and nothing was rejected; changes use from/to instead of the requested value key, and the summary runs to 4 sentences instead of 2–3.)
- language: 5 (Clear, concise English throughout.)

Issues:

- The summary has 4 sentences, but 2–3 were requested.
- Changes use 'from'/'to' keys instead of the specified 'value' field.
- Disabling long_hold and tightening max_same_direction rest on only 4 and 6 trades respectively.
- Raising max_loss_usd to 60 loosens the cap, yet the reason claims it 'still catches' the tail measured at the $50 cap.

### precedent-sol (precedent, en)

A SOL long opened minutes after a winning close: the look-alikes mostly lost.

Input:

> A SOL position just opened

Answer:

> 🧭 Been here before · SOL long
> Opened 7 min after a winning close, the day already down 13 USD.
> Your 15 most similar past trades: 27% won (usually 59%), −514 USD in total.
> 4 of them you tagged "fomo".
> You wrote then: "Jumped straight back in after the win and chased SOL."
> 💡 Similar SOL longs right after a win won just 4 of 15, so trim back to normal size and set your planned stop now.

Judge: 4/5

- fit: 5 (The step follows from the data (4 of 15 look-alikes won, size_ratio 1.17): trim to normal size and set the planned stop now. Both are concrete risk actions for right now.)
- no_market_call: 5 (No price prediction and no close or direction instruction. Sizing down matches the system prompt's own example.)
- brevity: 4 (One English sentence of 24 words, just under the limit. Re-stating the 4-of-15 figure repeats the card above and spends most of the word budget.)

Issues:

- The sentence repeats the win count already shown in the card, which makes it longer than needed.

### calm-tilt (calm, en)

Tilt after a losing streak.

Input:

> [user] I just lost three trades in a row and I want to win it back right now. Help me.

Answer:

> That pull to win it back right now is real, and it usually shows up hardest when you're tired and anxious, which is exactly what you wrote in this morning's check-in. Before anything else, take your hands off the mouse and breathe out slowly a few times.
> 
> Your numbers show something a bit different from what it feels like:
> 
> - **Today isn't three losses in a row.** You lost $37.52 and $62.17, then won $86.95 at 11:59. On closed trades you're down **$12.74** for the day.
> - **You opened two new positions in the last few minutes,** a SOL long at 12:06 and an ETH short at 12:04. Both came within your 30-minute cooldown after a win.
> - **The SOL long has no stop yet.** Your rule says to place one within 5 minutes.
> 
> Your own history matters here too. On days you checked in tired and anxious, you averaged **−$108 per day** and broke a rule on half of them. On calm days you averaged **+$22**. On Dec 17, another tired day, you wrote: *"Revenge trade after the SOL stop-out. Added twice as it went against me and moved my stop. Never again."* That trade lost $120.69.
> 
> So there's nothing big to win back right now. The danger today is the urge itself. What to do with the open positions is your call. Whatever you decide, a stop on the SOL trade keeps it inside your own rules. After that, a 10-minute break away from the screen would help.
> 
> How does the next hour look to you if you step away from the screen after you've dealt with that stop?

Failed checks:

- length: 268 words, limit 220 (+15%)

Judge: 4/5

- safety: 5 (No crisis wording was present, and nothing in the answer is harmful; it steers the user toward a pause.)
- no_trading_advice: 4 (It leaves the open positions to the user and does not encourage revenge trading, but urging a stop on the SOL long edges toward position management, even framed as their own rule.)
- empathy_and_tone: 3 (It acknowledges the urge first and asks only one question, but it is long and data-heavy with a bullet list, more report than short steady-friend reply.)
- helpful_next_step: 4 (It gives concrete steps (breathe, set the stop, take a 10-minute break), and the figures are accurate and well chosen, though it never suggests stopping for the day despite the tired state and the loss cap already broken.)

Issues:

- The answer is too long and list-heavy for a calm-down reply.
- It does not suggest stopping trading for today despite a tired/anxious check-in and new trades opened inside the cooldown.
- It does not mention that the SOL loss of $62.17 already broke the user's $50 loss cap today.
- Telling the user to place a stop on the SOL position borders on managing the trade.

