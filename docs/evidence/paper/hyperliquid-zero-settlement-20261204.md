# Hyperliquid Paper 零兑付结算复核

2026-12-04 北京时间 18:00–18:20。账户为 `polybot-outcome-paper@hyperliquid.service` 的独立模拟账本，未绑定钱包。核对 `/run/polybot-paper-hyperliquid/status.json`、PMJ 账本副本及 Hyperliquid 官方 `settledOutcome` 返回值。

18:19 的账本副本记录 `#582970`、`#583060`、`#583070`、`#583120` 四个窗口。旧服务已结算 1 盘，3 盘待结算。`#583060` 和 `#583070` 的官方结果为 `settleFraction="0.0"`，表示 Yes 兑付零、No 兑付一。旧代码使用要求严格正值的价格解析器，因此这两个结算被跳过。

使用同一 PMJ 前缀分别运行旧版和候选。旧版仍为 1 盘已结算。候选在 18:20 的隔离测试中写入 3 条结算记录并进入 `#583170`，各条记录均包含官方响应哈希。两个 No 结果按 Yes 份额 `0` 入账，另一个已到期窗口按 Yes 份额 `1000000` 入账。测试样本没有模拟成交，累计结算盈亏为 0。模拟余额含新窗口挂单预留。

候选 release SHA-256 为 `45adb3e92c0192cd25ec24581ba52abe92f11d3c24a5376665262750fa147062`。隔离测试状态为 `/tmp/quant-hyper-settle-recovery.w33gHwUQ/status.json`，其账本位于同目录的 `ledger/journal`。接入修复、行情接口和结算结果语义分别在 Rust 测试及官方接口复查中验证。

[Hyperliquid 公开结果查询](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint/spot)

## 生产模拟账本复核

18:24:52.090 在收盘前约 7.9 秒发起 Hyperliquid Paper 维护。服务复用原 PMJ，18:25:22 仍在运行，已进入 `#583180`。Dashboard 读取到已结算 5 盘，待结算 1 盘，为当时正在运行的一盘。发布前为 2 盘已结算、3 盘待结算，随后 2 个原先漏结的 No 窗口得到处理，18:20–18:25 窗口也在到期后正常结算。该时点有成交盘数和已结算盈亏仍为 0。
