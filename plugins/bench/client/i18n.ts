// Strings of sealpilot.bench's browser part. The trial-page keys are the ones the trial page used before the
// move, so the text is unchanged.
import type { I18nBundles } from "@sealpilot/plugin-client";

export const strings: I18nBundles = {
  en: {
    benchNote:
      "Random entries: {k} trades compared, each with 20 entries at random times within 3 days of it, same direction, held as long, the same {fee} fee per side taken off. Your trades made {real} on average, the random entries {ctrl}; {beat} of your trades did better than their own.",
    benchNone: "Random entries: a trade is compared once prices for 3 days after its open exist; none yet.",
    benchPending: "{n} more wait for those prices.",
    benchNoPrices: "{n} have no OKX market to compare with and are left out.",
    tradeTitle: "Against random entries",
    tradeDone: "This trade made {real} on its size; 20 random entries within 3 days of it, same direction, held as long, made {ctrl} after the same fees.",
    tradeBeat: "Better than random entries.",
    tradeLost: "No better than random entries.",
    tradeNoPrices: "No prices to compare with ({note}).",
    tradeWaiting: "Compared once prices for 3 days after the open exist, from {at}.",
    tradeQueued: "Waiting for the next pass.",
    tradeNone: "Compare this trade with random entries near it, in the same direction and held as long.",
    tradeAsk: "Compare",
    tradeAsking: "Asking…",
  },
  zh: {
    benchNote:
      "随机入场对照：已比较 {k} 笔。每笔在开仓前后 3 天内随机挑 20 个时间入场，方向和持仓时长与原交易相同，并扣掉同样的手续费（每边 {fee}）。你的交易平均每笔 {real}，随机入场平均 {ctrl}；{beat} 的交易好于各自的随机入场。",
    benchNone: "随机入场对照：每笔交易要等开仓 3 天后有了价格才能比较，目前还没有。",
    benchPending: "还有 {n} 笔在等这些价格。",
    benchNoPrices: "{n} 笔在 OKX 没有对应合约，不参与比较。",
    tradeTitle: "和随机入场比",
    tradeDone: "这笔交易按仓位计 {real}；开仓前后 3 天内随机 20 次同方向、同持仓时长的入场，扣掉同样的手续费后平均 {ctrl}。",
    tradeBeat: "好于随机入场。",
    tradeLost: "没有好于随机入场。",
    tradeNoPrices: "没有可对照的价格（{note}）。",
    tradeWaiting: "开仓 3 天后有了价格就会比较，{at} 起。",
    tradeQueued: "等下一轮处理。",
    tradeNone: "把这笔交易和它前后同方向、同持仓时长的随机入场比一比。",
    tradeAsk: "比较",
    tradeAsking: "提交中…",
  },
};
