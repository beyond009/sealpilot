# tastytrade（Beta）

[English](tastytrade.md)

SealPilot 可以读取 [tastytrade](https://tastytrade.com) 券商账户：美股和 ETF 的持仓、止损单、未成交委托、账户净值和股票成交。暂不读取期权、期货和加密货币。

连接方式是一个**只有 `read` 权限范围**的 OAuth 应用。添加账户时和每天复查时，能交易的应用都会被拒绝。

## 创建只读凭证

tastytrade 要求先开启两步验证，应用才能拥有 `read` 权限范围（[My Profile → Security](https://my.tastytrade.com/app.html#/manage/security)）。

1. 登录 [my.tastytrade.com](https://my.tastytrade.com)，进入 **Manage → My Profile → API → OAuth Applications**，点 **+ New OAuth client**。
2. 填写表单：
   - **Client Name**：保留默认名称，或填 `sealpilot` 之类的名字。
   - **Redirect URI**：任意完整 URI，例如 `https://example.com/callback`。SealPilot 不用它，但表单要求必填。
   - **Scopes**：只勾选 **`read`**，不要勾 `trade` 和 `openid`。
3. 点 **Finish Setup** 之前先复制 **Client Secret**，它只显示这一次。（不需要 Client ID。）
4. 回到 **OAuth Applications**，点新应用旁边的 **Manage**，再点 **Create Grant**，复制显示的 **Refresh Token**。它不会过期。
5. 记下要关注的账户的**账户号码**，例如 `5WT00001`。tastytrade 的应用和 my.tastytrade.com 上都会和账户一起显示它。如果这个号码不属于这个授权，SealPilot 会提示。

在 SealPilot 的 **账户 → 添加账户 → tastytrade** 填入：

| 字段 | 填什么 |
| --- | --- |
| 账户号码 | 第 5 步的账户号码 |
| Client Secret | 第 3 步的 Client Secret |
| Refresh Token | 第 4 步授权的 Refresh Token |

tastytrade 官方的说明在 [OAuth2 authentication](https://developer.tastytrade.com/docs/authentication/oauth2.md)（英文）。

### 模拟环境（Sandbox）

tastytrade 的[模拟环境](https://developer.tastytrade.com/docs/sandbox.md)有独立的用户、账户和 OAuth 应用，可以用 [sandbox account tool](https://developer.tastytrade.com/docs/sandbox/tools) 创建。模拟环境的授权也能在 SealPilot 里使用：检查会识别出它属于模拟环境，账户显示为“tastytrade 模拟环境”。模拟环境每 24 小时重置一次。

## SealPilot 怎么确认凭证是只读的

- Client Secret 和 Refresh Token 由内核保管，不交给插件。内核用它们换取 15 分钟有效的 Access Token，并附加到每个请求上。`exchange.tastytrade` 插件看不到 Secret、Refresh Token，也看不到 Access Token。
- 检查时先取一个 Token，读出它带的权限范围；再向 tastytrade 申请**只带** `trade` 的 Token。只读的应用会被拒绝签发；如果拿到了，说明这个应用能交易，SealPilot 会拒绝它。
- 如果两个回答都不能证明凭证是只读的（例如 tastytrade 的 Token 服务出错），账户会被拒绝，提示“没有确认这个授权不能交易”。请稍后再试。
- 账户号码必须是这个授权能读取的账户。
- 其他所有请求都只申请 `read` Token。

## 读取哪些内容

- **实时**：股票和 ETF 持仓，数量以股为单位，按 tastytrade 的标记价格计算。平仓方向的止损单和止损限价单算作这笔持仓的止损；括号单里的止损要等开仓单成交后才算。没有私有推送，所以每分钟读取一次。
- **历史**：股票成交按每个代码的平均成本重放，算出每笔平仓的盈亏，包含 tastytrade 的监管费、清算费和佣金。每小时同步一次。
- **规则**：必须设止损、单笔止损风险、每日亏损上限（按你自己时区的日期）、亏损加仓、最长持仓等规则和合约账户一样生效。强平和资金费相关的规则不会触发，因为股票没有这两样。最长持仓按自然小时计算，周末持有也计入。

## 已知限制

- 跳过 tastytrade 的期权、期货、加密货币和其他品种。
- 拆股、改代码、转入持仓等公司行动不会重放。SealPilot 没见过买入的股票被卖出时，不平掉任何仓位，也不计入结果。
- 不导入股息和利息。
- 股票交易的图表暂时没有 K 线。
