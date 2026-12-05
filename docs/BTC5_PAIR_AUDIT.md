# BTC5 双边报价校验

同一个 BTC5 市场的 Up 和 Down 各持有相同份数，每对可以合并为 1 pUSD。只有完整获得两边持仓，并计入实际成交成本、手续费和其他费用后，才能确认锁定利润。[Polymarket 仓位合并与兑付](https://docs.polymarket.com/trading/positions/manage)

Polymarket 公布的批量接口并行处理单张订单并返回各自的结果。FOK 的全成或全撤也适用于单张订单。两张一正一反的 FOK 仍可能只成交其中一张。当前公开 CLOB 接口下，该校验命令没有下单入口。[批量订单](https://docs.polymarket.com/api-reference/trade/post-multiple-orders) · [FOK 订单](https://docs.polymarket.com/trading/place-orders#market-order-types)

## 从实时盘口计算

```bash
cargo build --release --locked -p pm-engine --features paper,strategy
target/release/pm-engine btc5-pair-audit /opt/polybot/run/feed.sock 15000000 50000 10000
```

示例要求每侧 15 份、双边成交后至少有 $0.05 的估算净利，另计 $0.01 费用余量。数量及美元字段均采用六位小数的整数单位。程序使用 Manager 携带的市场费率，读取两侧卖盘并逐档走到目标份额。Manager 在读快照时检查各侧年龄。校验器在两份回包后再检查，要求快照最多 2 秒旧，且彼此时间差不超过 250 毫秒。按档向上计提五位小数的手续费，并在最差所需限价重算一次。费用余量用于覆盖模型之外的额外费用。真实费用和分笔取整以成交回执为准。[费率和精度](https://docs.polymarket.com/trading/fees)

- `profit_floor_not_met` 表示按当前可见深度和限价估算，利润低于指定目标。
- `slippage_erases_target_profit` 表示按盘口各档成交的估算达标，但按两个限价重算后低于目标。
- `positive_estimate_atomic_execution_unverified` 表示限价估算达标，双腿执行条件仍欠缺。
- `depth_missing`、`insufficient_ask_depth` 和 `snapshots_stale_or_unaligned` 表示盘口证据不足。

输出的 `payout_if_both_filled_micros` 以两腿都取得完整份额为前提。公开盘口可以在实际发单前变化，结果中的成本和盈亏是估算值。

## 爱尔兰只读验证

2026-12-03，北京时间 17:25:00–17:25:23 的有效报价样本位于 BTC5 切窗附近。按示例参数读取 80 次，38 次得到完整的双边报价，全部低于利润门槛。31 次至少一侧无可用深度，9 次无法满足 15 份，2 次快照时间不合格。最好的完整报价需要 $15.511530 含费及余量，对应 $15 双边兑付，估算差额为 −$0.511530。证据在 `/tmp/wvm-btc5-pair-verified.HseFLm/observations.jsonl` 和 `summary.json`。这段观测覆盖两个连续窗口的切换附近。

另做了 120 次单侧衔接读取。使用发出请求前的时间只能读到 77 次。由 Manager 在取深度时检查年龄则读到 120 次，有 43 次返回的快照时间晚于旧请求的预先读时。校验入口使用新的取时方式，并在双边回包后再次核对时效，部署中的 WVM 入口仍使用原版本。
