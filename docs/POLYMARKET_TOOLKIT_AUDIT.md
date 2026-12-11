# Polymarket Toolkit 只读集成评估

评估日期为 2026-12-07。上游固定在 `d6d131ebc8e1fe2b5a32e832667b9cce7f696c82`。根包版本 0.7.0，MCP 包版本 0.7.3。本次把 Toolkit 用作独立对账和诊断工具。离线脚本从现有成交、盘口和 Polygon 回执计算结果，未安装 Codex 插件，也未运行任何交易执行路径。本文时刻均为 UTC。

## 集成结论

| 能力 | 实测结论 | 采用方式 |
| --- | --- | --- |
| Activity 手续费残差 | 六个 BTC5 窗口共 83 条公开 TRADE、83 条 Polygon 成交事件。14 个正手续费组全部出现在仅 Taker 响应中。前次 79 个可比组的手续费误差均小于 $0.00001 | 使用方向化现金残差做独立对账，并校验字段、同样本范围和链上数量 |
| Python 现金流 | 同一批六窗净额 **−$103.640390**。逐窗结果与 Polygon 成交现金、手续费及 Gamma 结算一致，最大绝对差低于 $0.000001 | 采用受控范围的对账思路。历史窗口以已核实 REDEEM 或仓位估值计算，严防重复计入已赎回份额 |
| 成交角色 | 较早的 12 月 6 日晚段存档有 717 条全量响应。采用既有公开键得到 710，Toolkit 得到 708 | `pm mix` 用于快速画像。逐笔角色与成交身份优先使用链上关联证据，并保留无法核实的分笔 |
| Markout | 六窗总计查到 10,208 条市场成交，CLI 的每市场 1,000 条上限只保留 5,884 条。1 秒结果覆盖 73/83，取完游标后覆盖 83/83 | 历史研究采用完整分页、严格后续成交或收到的中间价。每个阶段和期限都报告覆盖 |

这次确认了一个可复现的去重损失。在开盘为 `2026-12-06 15:50:00` 的 BTC5 窗口，交易 `0x1094a237b71dbe59f4c314542398ed217f2df97406f681b042b4f50fba0c5db2` 的日志索引 **134** 和 **136** 各买入 30 份 Up，价格均为 52¢。两条 API 记录连整秒也相同。旧参考把它们折叠，漏掉 **30 份、$15.60**。按日志身份重放后该窗净额为 **−$23.40**。这笔链上证据适用于 Toolkit 的 Set 去重以及现有按经济字段构造的公开键。晚段 710 → 708 另含一个时间范围边界和一个仅价格不同的键碰撞。早段 Toolkit 为 470 行，原全量响应为 475 行。不同条件内的重复响应需要独立判断。

[固定上游源码](https://github.com/runesleo/polymarket-toolkit/tree/d6d131ebc8e1fe2b5a32e832667b9cce7f696c82)

## 盈亏、活动和角色

- 六窗为 2026-12-06 15:35–16:05。输入来自按 condition 查询的公开 Activity 和此前存档的成功 Polygon 回执。逐组核对交易、token、买卖方向和份数，再逐窗核对 Gamma 结果及 API 赎回。这组六窗为 BUY 和 REDEEM 样本。没有观察到 SELL、SPLIT 或 MERGE。已对齐的历史手续费合计 **$3.830670**。钱包级返佣未分摊入这六个窗口。
- 11 月 19 日 BTC5 历史导出共有 1,499 条分笔和 199 条窗口汇总。成交条数与汇总相等的 106 窗覆盖 1,478 笔。按赎回计算为 **+$1,522.36**，与既有赎回口径汇总一致。按理论结算计算的既有汇总为 **+$1,347.36**，相差 **$175.00**。归档另外有钱包级 Maker 返佣 **$415.1887** 和 Taker 返佣 **$2,334.8242**，时间范围超出这批成交。两类返佣均保留钱包口径。
- 独立测试覆盖 BUY、SELL、SPLIT、MERGE、REDEEM、未赎仓位和两类返佣。Toolkit 将 `TAKER_REBATE` 标为不支持。合成用例中它报告 $2.25 并标记不完整，计入 Taker 返佣后为 $2.375。组合订单、CONVERSION 及新增经济活动也会限制可审计口径。公开单窗结果无法验证上游 v1 的 **0.2% MAPE**。
- `pm fees` 的 `netAfterFees` 在成交游标被截断时仍会计算。实测 10,000 笔截断样本把部分成交费用、Maker 返佣和全期排行榜合并。应在同一窗口、同一资产、同一经济口径对账。较新钱包级快照区分 `realized_pnl`、`wallet_income` 与 `settled_pnl`。
- 零费用可能来自 Maker、免手续费或精度阈值。实测正手续费与 Taker 子集相符，且样本只覆盖这六个 BTC5 窗口。SDK 的费用函数还会将无法识别的方向计入零费桶。费用残差和成交角色需先通过输入校验。
- v2 游标必须带原查询条件。Python 分页保留内容相同的分笔，跟随带游标的空页并检测已消费游标。TS Activity 会识别相邻指纹和自循环。空页带下页游标时，TS 提前结束且未报不完整。通用 TS 分页也未传播完整性状态。真实请求验证了主动设置两页上限时 TS 能提示截断。回归用例覆盖空页差异。

[Polymarket v2 迁移说明](https://docs.polymarket.com/migrate/data-api-v1-to-v2) · [Activity 字段](https://docs.polymarket.com/api-reference/feeds/list-account-activity) · [Toolkit PnL Skill](https://github.com/runesleo/polymarket-toolkit/blob/d6d131ebc8e1fe2b5a32e832667b9cce7f696c82/skills/polymarket-pnl/SKILL.md)

## 成交质量和行为

六窗平均 Markout 以美分/份计。表中前两列使用 Toolkit 的 ±5 秒 VWAP。后两列使用相同原始市场成交，参考成交必须发生在目标账户的成交整秒之后、窗口结束之前。标准 CLI 默认期限为 10、30、60 秒，CLI 支持自订，MCP 封装只提供分笔数参数。Toolkit 的短窗口在 `tau ≤ 5` 时可以纳入成交同秒，`tau < 5` 时也可以纳入成交之前的数据。市场基准以可取得的全市场 Taker 成交为主，未逐笔配对角色、时间和剩余结算时长。以下数值尚不足以估计逆向选择相对同类 Maker 的幅度。

| 期限 | CLI 上限均值 | 覆盖 | 严格后续均值 | 覆盖 |
| --- | ---: | ---: | ---: | ---: |
| 1 秒 | +1.95¢ | 73/83 | +1.60¢ | 83/83 |
| 5 秒 | +0.59¢ | 73/83 | +0.73¢ | 83/83 |
| 10 秒 | −4.64¢ | 73/83 | −3.81¢ | 83/83 |
| 30 秒 | −11.99¢ | 77/83 | −10.88¢ | 83/83 |
| 60 秒 | −6.15¢ | 72/83 | −8.01¢ | 71/83 |

已有 `fvm-rep` 导出中有 2,723 笔 FVM 实际可见成交。BTC 为 2026-11-25 16:00:10 至 12-03 03:59:09，ETH 为 11-25 16:00:13 至 11-27 03:55:47。按每个成交整秒之前的已见仓位判定首笔、买重侧、买轻侧、平衡后再开和同秒双侧。第一批同秒双侧保留为单独标签。仓位从该历史导出的首个观察开始累计。配对部分使用各侧平均成本，方向部分用剩余份额和 Gamma 官结计算。下表金额为可见买入样本的毛额。

| 样本 | 笔／窗 | 首批距开盘中位数 | 首次另一侧距首批中位数 | 配平毛额 | 方向毛额 |
| --- | ---: | ---: | ---: | ---: | ---: |
| BTC5 | 2,402／136 | 23 秒 | 42 秒，112 窗 | −$99.29 | +$1,363.01 |
| ETH5 | 321／31 | 5 秒 | 30 秒，22 窗 | −$16.94 | +$83.79 |

轮询盘口以接收时间与源时间共同约束，最多允许 6 秒价龄。要求源时间明确晚于成交整秒时，旧快照在 1 秒期限无可用样本。5 秒时 BTC 首腿、加重侧、补轻侧分别为 **+2.43¢、+2.00¢、+1.43¢**，按分笔等权，覆盖各为 166/210、715/931、731/974。ETH 对应为 **+1.97¢、−0.63¢、−2.94¢**，覆盖为 29/36、88/107、107/132。脚本同时输出 10、30、60 秒和结算，并列出各期限可用笔数。

成交侧条件模型使用开盘前 60 秒 Binance 价锚、成交前已完成秒线、成交前盘口接收时间和已见仓位。有效 Binance 对齐为 BTC 2,223/2,402、ETH 304/321。沿用原样本的时间边界，2026-11-30 00:00 前训练，之后按整窗评估。BTC 样本外 39 窗、296 个单边成交秒，Brier 为训练基率 **0.2505**、盘口中间价 **0.2934**、盘口与库存 **0.2520**、加入 Binance **0.2530**。ETH 无同口径后段测试窗。这批已经用于既有研究的历史数据只支持时间切分诊断。可见成交侧模型没有复现足以超过训练基率的优势，也没有观测挂单或撤单决策。

### 对照账户

| 账户 | 公开钱包 | 12 月 7 日查询的最近 500 条公开成交 | SDK 角色估计 |
| --- | --- | --- | ---: |
| FVM | `0xd84403efd50b49a1d8a7181627e00307e6ea5908` | 500 条 BTC5 | 452/496 Maker |
| DSP／Dangerous | `0xc53375ff94e96100f2b30a4b5775db35218d69a9` | 500 条 BTC5 | 409/490 Maker |
| RN1 | `0x2005d16a84ceefa912d4e380cd32e7ff827875ea` | 500 条其他市场 | 389/500 Maker |

三组均有后续游标。按相同的六个 BTC5 市场核对，DSP 有 673 条分笔，RN1 返回 0 条。DSP 在同一市场成交参考下 10 秒和 30 秒均值为 +0.34¢、+0.66¢，覆盖 673/673 和 670/673。RN1 对 11 月 19 日 05:05 至 17:30 开盘的 150 个 BTC5、149 个 ETH5 condition 也返回 0 条。这些采样窗口无法支持 RN1 的 BTC5/ETH5 行为评估。

[RN1 公开资料](https://polymarket.com/profile/0x2005d16a84ceefa912d4e380cd32e7ff827875ea)

## 入口与现有系统

| 上游入口 | 实际实现 | 与现有系统的关系 |
| --- | --- | --- |
| Profile Skill、`profile`、`pm_profile` | Skill 读取排行榜、持仓、活动并用规则归类。CLI 从榜单地址和有限持仓页生成快照 | 账户发现和快速画像。阶段与角色继续使用本地研究输入 |
| Brier Skill、`brier`、`pm_brier` | 以 `avgPrice` 当作概率，把可赎且有价值持仓记胜。CLI 只从有限持仓样本计算 | 盘口或自有显式预测已有更合适的标签。均价是成交结果，无从观测 FVM 内部概率 |
| PnL Skill、`pnl-check`、`fees`、`pm_pnl_check` | Python 单独实现现金加现持仓。CLI `pnl-check` 只读榜和展示活动样本量。MCP 描述比实际能力更强，`fees` 无 MCP 入口 | 保留 pm-rs 的金额、结算和账本模型。用 Python 做对照 |
| `activity`、`mix`、`markout` 及同名 MCP 工具 | Data API v2，MCP 子进程复用 CLI。`pm_activity` 固定单页，`pm_markout` 不暴露窗口宽度参数 | 可浏览公开数据。历史审计采用固定范围、完整性检查及独立分笔身份 |
| `markets`、`scan`、`updown`、`pm_scan`、`pm_updown` | Gamma REST 市场、事件、成交量排序和结算信息 | 主要与现有市场发现及 Gamma 结算重复。SDK CLOB REST 和 WebSocket 提供实时快照、订阅和消息，历史盘口继续沿用已录数据 |
| `lb`、`pm_leaderboard` | v2 榜单与可选 CLI 本地快照差分 | 适合选样及公开口径对比 |
| `redeem`、`v2-check`、`pm_redeem_watchdog`、`pm_v2_check` | 可赎仓位样本及 CTF 提示。`pm_v2_check` 封装只运行静态清单 | 现有回执和归档继续作为结算对账来源 |
| `limits`、`cashflow`、`pm_rate_limits` | 本地限流表。CLI `cashflow` 通过 Polygon RPC 按区块扫描 pUSD 转出，失败区段只能提供部分结果 | 适合读配置和核对部分资本流。钱包提现口径与交易现金流不同 |

TypeScript SDK 的 Data API 公共读取、Gamma 市场和 CLOB 快照使用普通 HTTP 读取。公共 WebSocket 需要调用端维护历史采集和恢复状态。MCP 通过 12 个命令封装复用 CLI，在本地构建后完成了工具枚举、`pm_activity` 和 `pm_rate_limits` 调用。已有 pm-rs 的 `pm-ledger`、`paired-audit`、连续 recorder、二进制 capture replay 和策略判定使用各自的状态与收数协议。新增脚本位于 `scripts/research`，在离线侧复用这些已有研究产物。CLI、MCP、Python 的只读源代码已检查，独立 executor 仅核对包边界。单次本机离线实测中，SDK 对照、历史行为、Python PnL 与回执对照分别耗时 0.68、0.47、0.20 秒。当前样本未验证长期数据完整性或生产吞吐量。

## 复现

冻结公开响应与逐窗结果在本机证据目录 `~/pm-rs-evidence/polymarket-toolkit-2026-12-07/`。解压后快照 SHA-256 为 `151ea8851a14db87963653dbf60fa3965870c8ddf25c6941a1b09e69444dc8ad`。`fvm-research.json` 含本地输入哈希和全部分组结果。`toolkit-comparison-v2.json` 保留与旧回执汇总的首轮差异。`toolkit-pnl.json` 是独立按日志身份重算后的六窗结果。

```sh
audit_toolkit=/path/to/polymarket-toolkit
audit_history=~/workspace/polymarket/output
audit_receipts="$audit_history/btc5-fvm-spot-timing-2026-12-06/source-replay-6"
audit_chain=~/workspace/polymarket/research/btc5_conservative
audit_evidence=~/pm-rs-evidence/polymarket-toolkit-2026-12-07
audit_run=$(mktemp -d)

gzip -dc "$audit_evidence/market-snapshot.json.gz" > "$audit_run/market-snapshot.json"
node --experimental-strip-types scripts/research/toolkit_compare.mjs "$audit_toolkit" "$audit_history" \
  "$audit_run/market-snapshot.json" > "$audit_run/toolkit-comparison.json"
python scripts/research/toolkit_pnl_compare.py "$audit_toolkit" "$audit_receipts" \
  "$audit_run/market-snapshot.json" "$audit_chain" > "$audit_run/toolkit-pnl.json"
~/fvm-rep/.venv/bin/python scripts/research/fvm_fill_audit.py ~/fvm-rep > "$audit_run/fvm-research.json"

TOOLKIT_DIR="$audit_toolkit" node --experimental-strip-types --test scripts/research/toolkit_contract.test.mjs
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s scripts/research
```

Node 22.6+ 可用，实际运行 Node 24.10。回执重跑需要 Python 的 `httpx`、`websockets`，FVM 历史分析需要 `pyarrow`。联网刷新时在第一条 Node 命令的快照路径后加入 `--fetch`，并使用尚不存在的快照路径。本机 Node 的联网调用启用了 `NODE_USE_SYSTEM_CA=1 NODE_USE_ENV_PROXY=1`。上游根包 79 个测试、MCP 14 个测试、Python 48 个测试和 118 个子测试、本仓库 9 个研究测试通过。根包及 MCP 的类型检查和 MCP 构建通过。使用归档重跑三份分析，输出与归档均逐字节一致。
