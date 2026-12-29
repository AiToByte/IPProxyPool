# OPERATION — GW-R1 企业网关运维手册

> 跟踪表：`plan/2026年9月19日-GW-R1实施计划.md`；方法底座：banyan-skills（**独立仓库，不随本仓分发**，见文末「方法论底座说明」）。
> 本轮 Windows 记功能、Linux 记性能；eBPF/io_uring/MASQUE 只做 spike（§5）。

## 1. 一键起依赖

```powershell
docker compose up -d            # redis 6379 / clickhouse 8123 / prometheus 9090 / grafana 3000
docker exec ipproxy-redis redis-cli ping                                  # PONG
curl.exe -s "http://127.0.0.1:8123/" --data-binary "SHOW TABLES FROM proxy" --user "proxy:123456"
# proxy_telemetry_log
```

注意：宿主 9000 端口若被占用，compose 已把 CH 原生端口映射为
`127.0.0.1:9010:9000`（网关只用 HTTP 8123，不受影响）。

## 2. 启动网关与 Mock

```powershell
cargo build
D:\DevSoft\Conda\Miniconda3\python.exe log/launch_detached.py D:\DevSoft\Conda\Miniconda3\python.exe log/mockA.out log/mockA.err log/mock_upstream.py 8888 mock-a-us
D:\DevSoft\Conda\Miniconda3\python.exe log/launch_detached.py D:\DevSoft\Conda\Miniconda3\python.exe log/mockB.out log/mockB.err log/mock_upstream.py 8889 mock-b-jp
D:\DevSoft\Conda\Miniconda3\python.exe log/launch_detached.py D:\DevSoft\Conda\Miniconda3\python.exe log/mockC.out log/mockC.err log/mock_upstream.py 8890 mock-c-gb
D:\DevSoft\Conda\Miniconda3\python.exe log/launch_detached.py .\gateway\target\debug\pingora-proxy-gateway.exe log/gw.out log/gw.err
curl.exe -s -H "X-Api-Key: default_key" http://127.0.0.1:8916/   # 200（D3 缺省开门须带 Key）
curl.exe -s http://127.0.0.1:9091/metrics                # Prometheus exposition
```

后台进程必须经 `log/launch_detached.py`（DETACHED，不继承控制台），
日志一律落 `log/`，禁放 C 盘；`Get-NetTCPConnection` 禁用，
探活用 `curl --max-time`。

OPT-2 环境门：D3 起默认开启，无 `X-Api-Key` 头直接 403，
有头（即使错 Key）走租户鉴权（403/429）。本机开发带默认 Key
`default_key`（SDK/脚本已默认带，curl 手工加 `-H`）。

> ### ⚠️ `REQUIRE_API_KEY=0` 的真实语义 ≠「没有鉴权」（OPT-R12 实测澄清）
>
> 关掉鉴权门**不等于**放开匿名访问。实测（release 二进制，2026-09-29）：
> `REQUIRE_API_KEY=0` 时，**完全不带 `X-Api-Key` 的请求返回 200 并获得完整
> 代理服务**。机制是网关把无头请求**静默补成默认租户**
> （`unwrap_or_else(|| DEFAULT_API_KEY.to_string())`），而默认租户是
> **qps 10000 / 并发 10000** 的满额配额。
>
> 也就是说：`REQUIRE_API_KEY=0` 的语义是「**全网共享一个满额身份**」，
> 而不是「没有鉴权」。凡能连到该端口的人，都拿到同一个满额租户。
>
> **因此它只适用于本机开发或隔离网络，绝不可用于生产。**

> ### `API_KEY`：生产必须覆盖默认 Key（OPT-R12 B1）
>
> 启动时读 `API_KEY` env：
>
> | 配置 | 生效的默认租户 Key | `X-Api-Key: default_key` |
> | ---- | ------------------ | ------------------------ |
> | 未设 `API_KEY` | `default_key`（公开弱值，仅供开发） | 有效 |
> | `API_KEY=<强随机值>` | 该值 | **立即 403 失效** |
> | `API_KEY` 为空／等于 `default_key` | **不注册任何默认租户**（全部 403） | 403 |
>
> - **一旦设置 `API_KEY`，`default_key` 立刻失效**（不再注册），旧客户端
>   会收到 403。升级前请确认所有调用方（含 5 个 SDK，SDK 默认带
>   `default_key`）都已改为传新 Key。
> - 误配（空串／纯空白／显式等于 `default_key`）**fail-closed**：不注册默认
>   租户、全部请求 403 —— 宁可拒绝服务，也不接受一个"等于没配"的 Key。
> - 生产取强随机值，例如
>   `API_KEY=[System.Guid]::NewGuid().ToString('N') + [System.Guid]::NewGuid().ToString('N')`
>   （Linux：`head -c 48 /dev/urandom | base64`）。注意 Key 经 `X-Api-Key` 头
>   传输，请确保不落进 shell 历史与日志。
>
> ### 危险组合的启动告警（OPT-R12 A1）
>
> 「弱默认 Key ＋ 满配额 ＋ **非回环**监听」三者同时成立时，网关启动会打
> 一条 `WARN`，并逐条给出整改动作。三者缺一不告警，因此本机开发与生产
> 正确配置都不会被这条打扰。

### 2.1 控制面节点热更新（步骤 52）

不重启网关增删节点，且重启后保持：

```powershell
# 启动参数（均可选；ADMIN_API_KEY 必须设为非空值，否则 Admin API 全部 401）
$env:ADMIN_API_KEY = "<强随机值>"
$env:ADMIN_ADDR = "127.0.0.1:9092"                   # 缺省；容器内须 0.0.0.0:9092
$env:NODES_FILE = "D:\IPProxyPool\data\nodes.json"   # 缺省 data/nodes.json；空串=关闭持久化
.\gateway\target\debug\pingora-proxy-gateway.exe
```

```powershell
# 新增（IPv4；tier 仅三档；free-* 前缀保留给免费池）
curl.exe -s -X POST http://127.0.0.1:9092/api/v1/nodes `
  -H "X-Admin-Key: <key>" -H "Content-Type: application/json" `
  -d '{\"ip\":\"203.0.113.10\",\"port\":8080,\"country\":\"US\",\"tier\":\"residential\",\"provider\":\"vendor-a\",\"weight\":100}'

# 删除托管节点；重启后仍不在
curl.exe -s -X DELETE http://127.0.0.1:9092/api/v1/nodes/203.0.113.10:8080 `
  -H "X-Admin-Key: <key>"
```

运维要点：

- **文件存在即权威**：`NODES_FILE` 存在时启动只读文件，硬编码 seeds 仅在文件不存在时使用。
  文件损坏/版本不符会**拒绝启动**（不会静默回退 seeds）。
- **写入顺序**：临时文件 + fsync → 原子 rename → 应用选路池。落盘失败返回 `500`
  且内存不变；应用失败会尝试回滚文件。跨进程无文件锁，同一个 `NODES_FILE`
  只能由一个网关进程写（多实例请各自分文件）。
- **不落盘**：免费池 `free-*`（每轮 merge 重建）与 `TEST_POOL_NODES`（测试注入）。
  免费节点不可删除；要摘除请把权重调为 `0`（下次 merge 后权重由免费池策略重新决定）。
- **调权持久化**：`PATCH /nodes/{addr}/weight` 对托管节点按 `provider+country`
  整组落盘（0=摘除）；自动调权（干旱抬权）刻意不落盘。
- **凭据**：节点文件含上游 `username`/`password` 明文，Unix 创建为 `0600`，
  Windows 依赖目录 ACL；`.gitignore` 已忽略 `data/`。备份按凭据对待。
- **恢复**：停网关 → 修复/替换 `nodes.json` → 启动。删除该文件会让下次启动
  重新使用 seeds（等于重置托管清单），操作前先备份。
- **容器**：`docker compose --profile gateway up -d gateway` 映射
  `127.0.0.1:9092`，`NODES_FILE=/app/data/nodes.json`，命名卷 `gateway-data`
  跨 recreate/down-up 保留；`.env` 里覆盖 `ADMIN_API_KEY`
  （缺省 `change-me-admin-key` 仅开发用）。

---

### 2.2 租户状态持久化：余额会不会跨重启（OPT-R18 P2-2）

> `TENANT_STORE=redis` 是 fail-closed 启动模式：Redis 连接或初次状态加载失败会让进程以非零状态退出；它不会静默回退到内存。

**先说结论：缺省不保。** 不设 `TENANT_STORE` 时租户表在进程内存里，重启后
余额、启停状态、累计流量全部回到初始值（余额回到 `100.0`）。

这不是猜测，是实测留痕（TASK_PLAN 步骤 60）：同一份二进制、同一个端口，

```
run1: GET /api/v1/tenants        → balance_usd: 100.0
      PATCH balance = 42.5
      GET /api/v1/tenants        → balance_usd: 42.5     ← 生效
      杀掉进程，重新启动
run2: GET /api/v1/tenants        → balance_usd: 100.0    ← 归零
```

要保住，显式打开写穿：

```powershell
$env:TENANT_STORE = "redis"          # 缺省 memory；只认 memory|redis
$env:TENANT_FLUSH_SECS = "5"         # 最大持久化延迟（秒），缺省 5
$env:TENANT_REDIS_PREFIX = "ipp:tenant"   # 键前缀，缺省 ipp:tenant
$env:REDIS_URL = "redis://127.0.0.1:6379/"
```

运维要点：

- **语义边界**：**配置决定「有哪些租户」，Redis 只决定「它们现在什么状态」。**
  `register_tenant`（当前来自 `API_KEY`）是租户存在性的唯一来源；Redis 里的
  记录**不会**复活一个已从配置里删掉的租户。反过来 `is_active` /
  `balance_usd` / `total_bytes` 会从 Redis 恢复。因此"删租户"仍然是改配置，
  不是删 Redis 键（删了也只会让它回到初始余额）。
- **周期写回不是数据丢失上限**：`TENANT_FLUSH_SECS`（默认 5 秒）是健康状态下的写回节拍；Redis 故障或写回积压会扩大未持久化窗口。收到关停信号后，应用标记 `draining` 并关闭 HTTP/CONNECT 与 Admin 租户 PATCH admission，等待活动 lease 最多 5 秒；随后请求周期 flusher 停止并有界 join，再执行最多等待 5 秒的 best-effort final flush。quiescence 超时、flusher 未确认终止、flush 失败/超时或 final flush 后仍有 dirty version 都会被报告为 incomplete，不能宣称完成持久化。Abort 会取消本地 Tokio task，但不回滚已经发送至 Redis 的命令。
- **关停探针与入口**：进入 `draining` 后，编排器应依据 `/readyz=503` 停止调度新流量；`/livez` 在 Admin 可响应时仍返回 200。HTTP/CONNECT 入口和 Admin 租户 PATCH 会拒绝新 admission。HTTP request context 的 RAII settlement 与 CONNECT tunnel settlement 均先于对应 lifecycle admission lease 析构；确定性测试覆盖了已观察到的字节与最终 tenant 状态。该本地屏障仍不与 Pingora listener/runtime teardown 同步，不能推断所有服务回调已停止或进程已安全退出；当前 revision 的 Linux SIGTERM/Ctrl-C/live runtime 仍须独立验收。
- **`TENANT_STORE=redis` 要求持久化后端可用**：Redis 连接失败/超时，或租户状态读取失败/超时，启动以非零状态退出；不会启动为 memory、不会启动写回循环、也不会开启数据面 listener。修复 Redis/索引/记录读取问题后再重启。`TENANT_STORE=memory` 仍可在 Redis 不可用时启动，遥测与熔断工作者按原有 degraded 语义运行。
- Redis PING 恢复只会反映可选 Redis 依赖状态；它不重新配置 tenant store。required Redis 模式在连接及初次租户状态加载成功后才继续启动，并开始运行期健康探测。
- **启动顺序**：先加载 Redis，再起 flush 循环。反过来会让首轮 flush 把刚注册
  的初始余额（100）写回 Redis，把上次的余额覆盖掉——一个只在重启后才暴露的
  静默清零。`p2_2_load_must_precede_flush` 这条测试就是为了钉住它。
- **凭据**：Redis 的键名是 `{prefix}:{api_key}`，**明文含 API Key**。Redis
  实例要按凭据对待（ACL/密码/网络隔离），别用共享实例。
- **验证**（两条命令就够）：`PATCH /api/v1/tenants/{key}/balance` 改一个值 →
  重启 → `GET /api/v1/tenants` 看是否还是那个值。required Redis 启动失败时先确认
  进程以非零状态退出；若状态索引/记录读取失败，不会启动 flusher 或 listener。
5. **回滚**：把 `TENANT_STORE` 设为 `memory`，即可显式切回内存模式；这会跳过 Redis 租户状态加载，Redis 旧记录会保留供后续重新启用时使用。

---

## 3. 三家真 Key 灰度（GW-R2，用户给 Key 后执行）

1. Key 入库：走 secret 管理（禁进仓库），staging 先配 1 家 1 国；
2. `main.rs` 初始池把对应 `mock-x` 换成真实 `ip:port + username/password`，
   provider 名改为真实名（`oxylabs` / `brightdata` / `netnut`），country 照实；
3. 观察：`query_provider_sla` 5min 窗 + Grafana 403 比面板；
   套利阈值不变（<80 降权 0 / >95 恢复 100），降权即 `weight→0`（选路过滤摘除，
   池内保留可恢复），恢复 `weight→100` 即时生效，无需重启
   （R2-1 起真权重语义，`matches` 过滤 `weight==0`；GW-1 的 retain/remove 已退役）；
4. 计费对账：`tenant.total_bytes × tier单价` 与供应商账单按周对（另起 GW-R2）；
5. 全量：逐家逐国放开，每步至少观察 1 个 60s 套利周期。

## 4. 日常巡检

| 信号 | 位置 | 阈值/动作 |
|---|---|---|
| 成功率 | Grafana panel 1 | <99% 查 403 比面板定位 provider |
| P99 附加时延 | panel 2 | 持续>100ms（dev 基线 65ms）查预热/CB 日志 |
| 403 比 | panel 3 | 突增=被目标站反爬，确认 quarantine key 生效 |
| 带宽/余额 | panel 4 / tenant balance | 余额不足先 `set_active(key,false)` 停服再充值 |
| 熔断 key | `quarantine:{domain}:{ip}` | TTL 到自愈；内存 TTL 独立，DEL 键不清内存 |
| Stream 堆积 | `XLEN stream:proxy:telemetry` | 持续增长=CB 消费组 lag，查 `XINFO GROUPS`；R2-5 起 XADD 带 MAXLEN ~10 万（消费组全挂时老数据先丢，XLEN 封顶）；sink 启动清幽灵消费者，毒丸/重复即时 ack 不进仓 |
| 后台并发 | 网关日志 `[Prober]/[Prewarmer]/[Sweep]/[Arbitrage]` | R2-7 起三 60s ticker 启动错峰（`staggered start` 行对齐验证）；prober 20 并发 + Client 闲置 10min 淘汰；prewarmer 建链/握手探测 100 并发封顶（http 建链＋socks greeting，P2-6 起），`tickets`==探测节点数（票据环已删） |
| 配置覆盖 | 启动环境变量 | R2-8 起 `REDIS_URL/CLICKHOUSE_URL(_USER/_PASSWORD/_DB)/GATEWAY_ADDR/METRICS_ADDR/*_INTERVAL_SECS` 全 env 化（缺省沿用 code 常量，compose 有示例）；步骤 52 增 `ADMIN_ADDR/ADMIN_API_KEY/NODES_FILE`（详见 §2.1）；后台 CB/sink/arbitrage/free_pool 由 supervisor 托管（panic/退出即 backoff 重启，`supervisor_restarts_total{worker}` 计数）；数据面日志 5xx 全量、其余 1/1000（`gateway_logs_sampled_total` 可观测）；`/metrics` 读超时 5s + 并发 64 封顶 |
| 免费线水位 | `free_pool_nodes_total` / `free_pool_registry_entries` / `free_pool_positive_weight_nodes` | 默认关闭（`FREE_ENABLED=1` 开）；32 个显式 opt-in catalog feeds 经 HTTPS text/URI adapters，新增候选通过 `FREE_SOURCE_IDS` 选择且默认关闭；`free_pool_nodes_total` 保持兼容，表示通过 Registry 过滤并发布数；registry 原始条目和正权重发布节点由独立 gauge 显示；正权重不是按协议/国家/目标或动态健康筛选后的请求级保证 |
| 免费线来源新鲜度 | `free_pool_source_refresh_state{source,result}` / Admin `/freepool/sources` | `result` 为有限状态；`last_confirmed_at` 包括 304，`last_updated_at` 仅表示内容变化；错误保留有界 last-good 快照，过期后不再参与验证；调度按来源刷新，节点复检仍按 `FREE_FETCH_INTERVAL_SECS` 全局周期 |
| 免费线健康 | `free_pool_source_yield_total` / `free_pool_anonymity_total` | yield 只在来源返回新快照时累计，不因缓存快照重复计数；transparent 占比突增=来源质量恶化；来源使用稳定 ID，304 保留上次成功快照 |
| SOCKS 桥 | `free_pool_nodes_by_proto{proto}` / 日志`[SocksBridge]` | P2 起仅显式 `X-Proxy-Proto: socks5/socks4` 请求走桥；默认流量永不命中 socks（router 默认隔离＋peer 守卫＋粘滞 proto 复核三保险）；body 超 `SOCKS_MAX_BODY_BYTES`（默认 10MB）按失败计＋warn＋换节点重试 |


#### FreePool 发布证据

通过 `RUST_LOG=info,free_pool_evidence=debug` 启用，每次免费池发布产生一条 JSON 日志。只采集目标 `free_pool_evidence` 的消息体，避免与包含节点地址的其他日志混用。

批次包含进程随机 `run_id`、路由 `generation`、`published_unix_ms`、实际免费节点数 `published_nodes` 和 `nodes`。代号来自同一次路由快照提交，控制面或调权提交可使下一次免费发布的代号跳号。空发布也有代号。当 `nodes` 数量与 `published_nodes` 不一致时，将该记录视为证据不完整。

节点字段为随机条目伪名 `node_id`、出站 `protocol`、生效 `weight` 和可空的 `full_check`。完整证据含真实成功完成时间 `completed_unix_ms`、检查主来源和该候选当轮观测到的来源 ID 集合。轻量续期、304 和重新发布均不刷新完整校验时间。零权重节点保留在记录中，权重只表示发布时的静态状态。伪名在条目重建或进程重启后变更。该日志没有原始地址、出口地址、来源 URL 或凭据。跨实验臂的稳定伪名及目标网络事实另行采集。

#### FreePool 来源出站策略

来源下载默认只允许 HTTPS 443。`FREE_SOURCE_EXTRA_PORTS` 可配置逗号分隔的额外 HTTPS 端口，`FREE_SOURCE_DENY_CIDRS` 可配置额外禁止访问的 IPv4 CIDR。需要重启网关应用策略。无效配置会停用 FreePool 采集并记录错误。生产网络层还应按部署实际网段阻断内部服务与云元数据，并验证这些规则的覆盖范围。

IPLocate 混合 URI 来源 `iplocate-all-uri` 默认关闭。离线配对分析的输入格式和验收口径见 [FreePool 出站策略与评估](research/FREEPOOL-EGRESS-AND-EVALUATION.md)。

#### 网关在 Windows 上的生命周期限制（OPT-R14 B，P0）

> **Windows 上网关会在约 300 秒后自进退出（已修，请了解历史）。**

根因**不在本仓**，而在依赖：`pingora-core 0.6.0` 的
`Server::run()` 里有一行 `#[cfg(windows)] let shutdown_type = ShutdownType::Graceful;`。
Windows 上 `main_loop` 从不被 await（那段是 `#[cfg(unix)]`），
**没有信号等待**，`shutdown_type` 被硬编码为 Graceful ⇒
网关先 `sleep(grace_period)` 再 `process::exit(0)`。

- **现象：无 panic、无错误码，只有一句 `All runtimes exited, exiting now`**。
  本仓实测退出存活 **305~308s**（跨 FreePool 开关均复现）。
  正因如此难以定位，很容易被误以为“随机崩溃”。
- **修复：** `GATEWAY_GRACE_SECS` 改为**平台感知默认值**——
  **Windows 默认 86400s（1 天）**（仅为绕过框架限制），
  **Unix 仍为 300s**（那里是真正的优雅停机等待窗口，**行为零变化**）。
  Windows 上启动会打 `WARN` 写明该限制。
- **覆盖方式：** 需短命进程（如测试）显式设
  `GATEWAY_GRACE_SECS=1` 即可立退；Unix 上该变量仍是优雅停机窗口。
- **长期正确的修法：升级 Pingora** 到修复 Windows `main_loop`
  路径的版本。本仓未做（需联网解析新版本并重验整条数据面）。
- 回归防护：`python tools/check_windows_lifetime.py`（已进 CI）。
  把默认值“清理”回 300 在 review 中几乎看不出问题，但 Windows 上网关
  会重新开始自杀——这道门就是为防它。

#### 免费线供给侧可重复验证（OPT-R14 A）

```bash
# 探一个已在跑的网关
python tools/probe_free_pool.py --metrics http://127.0.0.1:9221/metrics
# 或顺带拉起网关、等一个抓取周期后自动判定
python tools/probe_free_pool.py --launch --wait 420
```

判定分四类，**刻意不含"节点数阈值"**：

| 判定 | 含义 | 该怎么办 |
| ---- | ---- | -------- |
| `VERIFIED` | 有节点通过验证并入池 | 供给侧链路完好 |
| `DEGRADED_ZERO` | 抓到候选但 0 个入池 | **不是缺陷**，见下方 churn 说明 |
| `FETCH_FAIL` | 没有任何源产出候选 | 抓取链路坏了，值得查（本机无公网 / 源全挂） |
| `INCONCLUSIVE` | 指标不可达 / 进程中途退出 | **不下代码结论**，见下方说明 |

> **公网免费代理存在天然 churn，池为 0 属常态而非缺陷。** 2026-09-30 实测两轮：
> Geonode 抓取 11275 个候选（intake 截到 `2000×2=4000`）、`tcp_fail` 2649/2962，
> 而**通过验证入池的分别是 30 个和 22 个**真实代理。逐轮波动明显。
> 正因如此，**本仓刻意不做"healthy ≥ N"的数量门**——那种门会周期性假红，
> 而假红门禁会被运维学会忽略，比没有门更糟。数量验证用上面的报告式探针。

> **`INCONCLUSIVE` 是一等公民，不是失败。** 本机实测网关在 detached 环境下约
> 5~6 分钟后自行退出（日志尾 `All runtimes exited`，无 panic），而免费代理首个
> 验证通过节点需约 5 分钟出现，两者窗口几乎重合。此时脚本若硬报 FAIL，等于用
> 环境问题污染代码结论。**该现象另有一个更严重的疑似 P0 根因**（异步上下文内
> drop tokio runtime，见 `log/gw-demo-end.err` 的历史 panic），已单独立项。

> **⚠️ 尚未验证：bandit 在真实 free 池规模（约 2000 节点）下的重分布。**
> 探针只覆盖**供给侧**（抓取→验证→入池）。重分布需要把每个请求归因到具体出口
> 节点，依赖 ClickHouse 遥测；本机 Docker/ClickHouse 不可用时遥测降级、无法归因。
> 已验证的结论仅限于 mock 三节点场景（1500 次请求 ⇒ 三节点均命中）。
> 另需注意量纲差异：free 臂的遗忘节拍是 1000 次（付费线 10000），churn 更高 ⇒
> 臂寿命更短 ⇒ 探索窗口比 mock 场景更宽——但这是**推断，非实测**。

| 免费套利 | `free_pool_action()` 函数分档（P3，非指标，无 exposition） | 池级成功率<50 摘除（TTL/复检自愈）/50~80 半权/≥80 hold；free 永不自动抬权（恢复走复检/health）；付费 80/95 冻结不动；Grafana 第 5 面板看水位＋verify 分布＋mismatch |
| GeoIP 画像 | `geoip_lookups_total{result}` / `geoip_mismatch_total` | 无库 Disabled 只观察不执法（首 tick 记一次 disabled）；mismatch 突增＝源站地理造假或库陈旧，先查库版本再定；执法留 Phase 4 |

租户管理：`register_tenant(id,key,qps,max_c,burst)` 注册（R2-3 起 burst 必传，常规取 `qps/10`）；`set_active` 启停；
计费 DC $0.2 / Res $3 / Mobile $15 每 GB；Free $0（计量字节但不计费，FreePool 节点 tier，Task 1 冻结）。R2-3 起余额≤0 鉴权直接 402（欠费），与 403（坏 Key/停用）区分；当次流量可扣成负数，下次请求拦截。
OPT-3 计费口径（已冻结）：只计最后一次 attempt 的出站字节，失败 attempt
的字节在重试前清零，不进账单；`logging` 侧不做补偿。

## 4.1 告警投递（Alertmanager）

> **本节为 OPT-R17 新增。** 此前本文档**完全没有**提到 Alertmanager，而
> `deploy/prometheus/rules.yml` 里的告警**默认不会送达任何人**——这是
> 一处会导致"以为有告警、实际收不到"的静默失效，故单列一节说明现状。

### 4.1.1 链路现状（务必先读）

```
Prometheus ──alerting.alertmanagers──▶ Alertmanager ──route.receiver──▶ 你的渠道
   :9090            (已接线, 常驻)        :9093          ("empty")
                                                    ▲
                                          刻意留空 ⇒ 收到即丢弃
```

三段链路各自的真实状态：

| 段 | 状态 | 说明 |
|----|------|------|
| Prometheus → Alertmanager | ✅ **已接线** | `deploy/prometheus/prometheus.yml` 的 `alerting.alertmanagers` 指向 `alertmanager:9093` |
| Alertmanager 服务 | ✅ **默认起** | OPT-R17 起从 `--profile observability` 移出，`docker compose up -d` 即启动 |
| Alertmanager → 人 | ❌ **不外发** | `deploy/alertmanager.yml` 的 `route.receiver: "empty"`，收到即丢弃 |

**结论**：18 条告警规则**会触发**，也会**到达 Alertmanager**（可在其 UI
分组、静默、确认），但**不会外发**给任何人。这是**刻意的**——
开发/本地环境误报到真实渠道会造成告警疲劳。

### 4.1.2 如何真正收到通知

1. 编辑 `deploy/alertmanager.yml`，按文件头说明**启用其一**：
   - `webhook_configs`（最通用：钉钉/企业微信/Slack/自建网关）
   - `email_configs`（SMTP）
2. 同步把 `route.receiver` 改为该 receiver 名（默认 `"empty"`）。
3. **重启 alertmanager 容器**（改的是 alertmanager 自己的配置，Prometheus 无需重启）：
   ```powershell
   docker compose restart alertmanager
   ```
4. 验证：
   ```powershell
   curl.exe -s http://127.0.0.1:9093/-/ready          # 期望 "ready"
   curl.exe -s http://127.0.0.1:9093/api/v2/alerts    # 期望能看到当前告警
   curl.exe -s http://127.0.0.1:9090/api/v1/alertmanagers   # 期望 Alertmanager 为 up
   ```

> **凭据红线**：含 token 的 webhook URL / SMTP 密码**绝不要提交进仓库**。
> 做法见 `deploy/alertmanager.yml` 末尾「凭据注入」节（推荐 `env_file` +
> 启动脚本生成运行时配置）。CI 有 `tools/check_no_plaintext_creds.py` 拦截。

### 4.1.3 常见误解（OPT-R17 实测澄清）

| 误解 | 实际 |
|------|------|
| "要改 `prometheus.yml` 才能接线" | ❌ 早已接好，**不需要**改 |
| "要在 prometheus 容器里挂 `alertmanager.yml`" | ❌ 那是 **alertmanager 容器**读的路径，挂进 prometheus 不会被读取 |
| "改完配置要 `restart prometheus`" | ❌ 改的是 alertmanager 侧配置，重启 **alertmanager** 即可 |
| "告警规则没写对，所以没告警" | 规则在 Prometheus `/alerts` 页面可见；`empty` 只影响**外发**，不影响规则求值 |

## 4.2 免费供给 SLO（OPT-R18 P2-3）

> **本节回答一个问题：`free_pool_nodes_total` 看起来健康，但免费线其实已经废了吗？**

免费池有三种"节点数正常、实际已经不可用"的失效方式，节点数一个都抓不到：

| 指标 | 它回答的问题 | 为什么节点数抓不到 |
|---|---|---|
| `free_pool_distinct_exit_ips` | 池里有几个**不同出口身份**？ | 几十个节点共用同一个出口 IP 时，节点数很漂亮，而 WAF 侧只看到一个身份——封禁一次就全灭 |
| `free_pool_median_age_seconds` | 节点**已经活了多久**（中位数）？ | 年龄贴近 0 说明池子是"漏斗"而非"池子"：节点高频死亡 + 补位，有效吞吐远低于节点数暗示的量 |
| `free_pool_yield_ratio` | 抓来的原始代理**多少能过质检**？ | 转化率坍塌时节点数会**滞后**才掉（旧节点还在 TTL 内），此时已经该查源站了 |

三条口径各自的读法：

- **出口多样性**：`distinct_exit_ips < 3` 且 `nodes_total > 0` 持续 30 分钟 ⇒
  `FreePoolExitDiversityLow`。查抓取源是否集中在同一网段/机房（免费源常常
  来自同一批云主机，看似几十个节点实为一个出口）。
- **年龄中位数**：`< 300s` 持续 1 小时 ⇒ `FreePoolAgeCollapse`。300s 是
  "抓取间隔 + 质检耗时"的量级，低于它意味着节点活不过一轮复检。此时应查
  `free_pool_verify_total` 的 fail 分布，判断是质检过严还是源站质量下降。
- **质检转化率**：`< 2%` 且 1 小时内质检样本 ≥100 ⇒ `FreePoolYieldCollapse`。
  样本量门槛是必需的，否则启动初期 `1/1 = 0%` 会立刻误报。

两条**空值语义**（有意为之，别当 bug）：

1. `free_pool_yield_ratio` 无样本时渲染 `NaN`（不是 `0`）。`0` 会被读成
   "转化率极差"，真相是"还没有样本"。
2. `free_pool_median_age_seconds` 空池时渲染 `NaN`（不是 `0`）。`0` 会被读成
   "刚进池"，真相是"池是空的"。

Prometheus 里 `NaN` 参与任何比较都是 `false`，故基于这两个指标的告警在无样本/
空池时**不会**误报——空池由既有的 `FreePoolDry30m` 负责，两者职责不重叠。

三条告警都以 `free_pool_source_fetch_ms_count` 作**启用态门槛**：`FREE_ENABLED=0`
（缺省）时免费线不跑，这些 gauge 停在初值，没有门槛就会在缺省配置下永久 firing
（`FreePoolDry30m` 踩过这个坑，见其规则注释）。

## 4.3 按 trace_id 互查日志与仓库（OPT-R18 P1-1）

> **本节回答一个问题：用户报了一条 502，我怎么在日志和 ClickHouse 之间对上同一条请求？**

每个请求在 `request_filter` 阶段拿一个 `trace_id`（`{unix_ms}-{pid}-{seq}`，
下游带 `X-Trace-Id` 则沿用），它同时出现在**两处**：

| 落点 | 形态 | 留存 |
|---|---|---|
| 网关日志 | `[Telemetry] trace_id=... status=502 ...` | 受日志轮转/容器日志保留期限制 |
| ClickHouse `proxy.proxy_telemetry_log.trace_id` | 字符串列 | 90 天（表 TTL） |

仓库是**长期留存**的那一半，所以互查要以仓库为起点：

```bash
# ① 从仓库捞这条请求的完整上下文（provider / 出口 IP / 重试次数 / 错误）
clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" \
  --query "SELECT event_time, client_ip, tenant_id, target_domain, out_ip,
                  provider, tier, country, status_code, latency_ms, retry_count, error_message
           FROM proxy.proxy_telemetry_log
           WHERE trace_id = '1790781750123-4242-7'
           LIMIT 1"
```

```bash
# ② 用同一个 ID 捞网关侧日志（docker 部署）
docker logs ipproxy-gateway 2>&1 | grep 'trace_id=1790781750123-4242-7'
```

```powershell
# ② 用同一个 ID 捞网关侧日志（Windows 宿主直跑）
Select-String -Path .\log\*.out, .\log\*.err -Pattern 'trace_id=1790781750123-4242-7'
```

反向（先有日志、要查仓库）把同一个 ID 填进 ① 即可，两个方向等价。

### 4.3.1 三个必须知道的边界

1. **空串 `trace_id` = 「该行产生于落地之前」，不是「trace 丢了」**。
   `manual/003_trace_id.sql` 之前写入的老行，`trace_id` 一律是 `''`
   （`ALTER TABLE ADD COLUMN` 的语义：元数据操作、不重写存量分区）。
   这类行只能靠 `event_time` + `client_ip` + `target_domain` 近似定位。
2. **日志侧会丢，仓库侧不会**。`R2-8` 有采样：5xx 全量 `info`，其余 1/1000
   全量（采样掉的走 `debug`，默认级别看不到）。故「仓库有、日志没有」是
   **正常现象**，反过来（日志有、仓库没有）才需要查泵链路
   （`telemetry_sink_up{backend="clickhouse"}`，见 §4.1）。
3. **`trace_id` 不是安全边界**。它由客户端可控的 `X-Trace-Id` 沿用，
   故**不得**用它做鉴权、去重计费或审计定责——它只用于排障串联。
   计费与幂等仍以 `event_id`（服务端发号）为准。

### 4.3.2 存量部署升级（必须做一次）

`001_schema.sql` 用的是 `CREATE TABLE IF NOT EXISTS`——表已存在时它**不会**
补列。故存量部署必须手动执行一次：

```bash
clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD" \
  --multiquery < deploy/clickhouse/manual/003_trace_id.sql
```

`ADD COLUMN IF NOT EXISTS` / `ADD INDEX IF NOT EXISTS` 幂等，重复执行无副作用。
**不执行会怎样**（CH 24 实测）：代码侧 `INSERT` 显式列出 `trace_id` 列，而表里
没有该列 ⇒ CH 报 **`NO_SUCH_COLUMN_IN_TABLE`（Code 16）**，`ChSink` 会**保留 ack
并在下一轮重试**（数据不丢，但仓库停更，`telemetry_sink_up{backend="clickhouse"}=0`
会告警）。这是**响亮的失败**，不是静默丢数据——但仍应在升级二进制**之前**先跑迁移。

> 反向的不一致才是静默的：**表里有列、代码不写它** ⇒ CH 补默认值（`String`→`''`）、
> 插入不报错、该列永远查不到。这正是 `trace_id` 当初缺失时的形态。
> 两个方向由 `analytics::tests::row_columns_match_ddl_columns` 双向拦住。

> 目录纪律：`deploy/clickhouse/` 顶层**只有** `001_schema.sql` 会被
> `docker-entrypoint-initdb.d` 自动执行（CH 官方 entrypoint 遍历顶层所有
> `.sql`）。一次性迁移脚本一律放 `manual/`，详见 `001_schema.sql` 末尾的
> 「目录约定」段。

## 5. Spike 结论（本轮不落地，详见 `docs/SPIKE_R2.md`）

- **eBPF Sockmap**：收益在内网小包高频场景最大；本网关瓶颈在出站 TLS
  与供应商 RTT，Sockmap 跳过用户态拷贝的收益 <5%，且需 CAP_SYS_ADMIN +
  内核 ≥5.8，运维成本 > 收益 → 不落地，GW-R2 复评。
- **io_uring**：tokio 已用其做文件 IO；网络面 Pingora 自有 epoll 优化，
  切 io_uring 需换 runtime，得不偿失 → 不落地。
- **MASQUE/QUIC 隧道**：供应商普遍只收 TCP 代理，QUIC 出口无对端；
  自建 Mesh 可用 WireGuard（模板见 `docs/EGRESS_MESH.md`）→ 隧道用 WG，
  MASQUE 延后。
- **BGP Anycast**：需 ASN/地址段与运营商会话，本轮只给方案文档，
  生产割接另起 GW-R2。

## 6. 故障速查

- 网关 503 全域：池被 quarantine 摘空（查 CB 日志 + Redis key）或 mocks 挂了；
 - 免费线零信任：免费节点**禁止**承载含认证/cookie/支付/银行流量（D1 起网关层强制：`tier=free`＋`Authorization`/`Cookie` 直接 403，租户侧规约同步：敏感租户绑定 tier≠free；`FREE_REQUIRE_ELITE=1` 为敏感实践）；Transparent 节点在 REQUIRE_ELITE=1 时被 merge 门强制过滤，为 0 时仅服务无归属流量（OPERATION 警告）；
 - VPN 免疫（H1/H2 加固后）：网关全链路直连（共享 Client 禁系统代理；桥/复检/探针显式代理本就免疫），结果与操作员本机 VPN 状态无关；`curl.exe` 从不走系统代理，可作真直连基线；匿名度分级是“出口 vs 直连基线”比较；
- 复检基址必须 https（启动校验，非法回落默认）；抓取源仅 http/https（file/dict/gopher 一律过滤，防 SSRF）；
- SOCKS 桥零信任延续：socks 节点同样禁敏感流量（与免费线同规）；握手/CONNECT 只连验证与请求目标，不做扫描；relay 只在 E2E 脚本出现，不进生产；
- GeoLite2 配库（P3）：MaxMind 账号取 license→下 GeoLite2-City.mmdb→挂载进容器/宿主→`GEOIP_MMDB_PATH` 指向→重启网关（热加载不做）；无库默认 Disabled，免费线行为不变（`geoip_lookups_total{result="disabled"}` 可见）；
  - **使用 GeoLite2 即须随部署附带下列署名**（见本节末「第三方数据署名」块）。
- GeoLite2 自动更新（P4，每周三 03:00 UTC）：`MAXMIND_LICENSE_KEY` 环境传入（不要落盘）后跑
  `python deploy/geoip_update.py --out-dir ./data`（干跑验证：无 key 时 exit 2＋usage）；
  Linux cron 例：`0 3 * * 3 cd /opt/IPProxyPool && MAXMIND_LICENSE_KEY=$KEY python3 deploy/geoip_update.py`；
  Windows schtasks 例：`schtasks /create /tn GeoIPUpdate /tr "python D:\IPProxyPool\deploy\geoip_update.py" /sc weekly /d WED /st 03:00`（key 经计划任务环境变量传入）；
  更新后重启网关（热加载不做）；生效标志：启动行 `[GeoIP] live DB loaded`＋`geoip_lookups_total{result="hit"}` 上涨；
  执法开关 `GEOIP_ENFORCE_MISMATCH=1` 仅在库 Live 且观察一段时间无误报后开（默认 0 只观察），
  开后 mismatch 按复检失败计（backoff＋`geo_fail`，TTL 内自愈）；
- 缺 Host 400：R2-2 起畸形请求（无 Host 头）直接 400，不占租户配额；
- 后台工人停转：CB/sink/arbitrage 由 supervisor 托管，`supervisor_restarts_total{worker}` 涨即正在自愈（指数 backoff 1s 起 60s 封顶）；
- 403 全拦截：X-API-Key 未注册或无头（D3 缺省开门；默认 `default_key` 已在 main 注册，带头即放行）；
- /metrics 无数据：确认走 :8916 有流量（intercept 的 403 也计数）；
- CH 查不到数：流式泵已上线（`ch_sink_group` 常驻，batch 5000/1s），查
  `SELECT count() FROM proxy.proxy_telemetry_log` 应随流量涨；不动则看
  网关日志 `[ChSink]`（insert 失败会 hold 住 ack 等 CH 恢复）；

### 端口 443 的 HTTPS 代理：TLS 证书怎么配（OPT-R15）

网关对端口 **443** 的 HTTP 节点走 **TLS**（`is_tls_for_node`），其他端口走明文。

**证书校验默认是严格的**（`PeerOptions::verify_cert` 缺省 `true`）——代理证书必须由
**受信任 CA 签发**，且 SAN 必须覆盖 SNI。SNI 取的是**目标域名**（请求的 `Host`），
不是代理地址，所以一个只签了 `localhost` 的证书会在访问任何真实目标时失败，
报错形如：

```
tls connect error cause: invalid peer certificate: UnknownIssuer, SNI: <你的目标域名>
```

**让网关信任自建 CA（零代码改动，框架正规通道）**：`pingora-rustls` 的
`load_platform_certs_incl_env_into_store` 会处理 **`SSL_CERT_FILE`** / `SSL_CERT_DIR`，
rustls 的 root store 在连接器构建时由它填充。启动前设置即可：

```powershell
$env:SSL_CERT_FILE = "C:\path\to\ca.pem"
```

**自签测试证书的两个坑（都会让 openssl 误报"没问题"、而 rustls 拒绝）**：

- **必须带 SKI + AKI**：缺 `AuthorityKeyIdentifier` 时 `openssl s_client` 仍显示
  `Verification: OK`，但 rustls / Python 严格模式报
  `Missing Authority Key Identifier`。别依赖校验器宽松。
- **叶证书 SAN 必须覆盖目标域名**，否则报 hostname 不匹配而非 UnknownIssuer。

**不要用「关闭证书校验」绕过**（此处更正 OPT-R15 步骤 45/46 留下的错误说法）：
pingora-core 0.9.0 的 rustls 连接器**确实能**关掉校验。`src/connectors/tls/rustls/mod.rs:213-258`
里 `HttpPeer::get_peer_options()` 恒为 `Some`（默认 `alpn=H1`），每次握手都会克隆出
自定义 config；`verify_cert=false` 或 **SNI 为空** 都被映射成
`VerificationMode::SkipAll`（同文件 `:361` 直接返回 `ServerCertVerified::assertion()`），
证书链与主机名**一个都不验**，且生产构建可达、日志上看不出异常。
⇒「反正关不掉」是错的，不能拿它当安全边界。正解仍是给代理配受信任证书。

**网关侧的失败关闭（步骤 71）**：`gateway/upstream.rs::build_http_peer` 现在
① 显式写死 `verify_cert=true` / `verify_hostname=true`，不依赖框架缺省值；
② TLS peer 的 SNI 为空、全空白或含控制字符时直接返回 **400**，不进入握手；
   明文 peer 不受影响（不进 rustls 连接器）。`request_filter` 对空 Host 的 400 是
   **另一道**守卫，分属不同回调，互不替代。单测
   `tls_peer_pins_certificate_verification_flags` 与
   `tls_peer_rejects_blank_or_control_sni` 分别钉住开关与空 SNI；把 `verify_cert`
   改成 `false` 或删掉 SNI 守卫都会当场判红（已实测变异）。

> **本轮未验证**：`SkipAll` 行为取证来自 pingora-core 0.9.0 源码，未做真实 TLS
> 握手下的 fail-open 活流量复现；Host 含端口时的 SNI 形态属既有契约（其后果是
> rustls 拒绝握手，而非绕过校验），本轮未改动。

**可复现验证**：`tools/verify_tls_egress.py` 生成 CA+叶证书并校验本地 443 代理链路；
端到端需再用 `TEST_POOL_NODES` 把 `127.0.0.1:443` 注入池（见下条）。

### 测试节点注入通道：`TEST_POOL_NODES`（仅测试用）

节点池由 `RouterEngine` 的 `ArcSwap` 持有，**没有运行时注入节点的公开 API**，
端到端验证需要把特定节点放进候选池时用这个变量。格式逗号分隔，每项
`ip:port:tier:country:provider:weight`，例：

```powershell
$env:TEST_POOL_NODES = "127.0.0.1:443:residential:HX:https-proxy:100"
```

**安全边界（刻意收紧）**：**默认空 ⇒ 零影响**（不设即行为不变）；**仅接受回环地址**，
公网条目直接拒绝并 `warn`（杜绝"用测试通道把任意地址塞进池"）；解析失败跳过并
`warn`、**不 panic**（测试通道不该有能力打挂网关）。

配合 `X-Proxy-Country: <country>` 可把选路唯一锁定到该节点，避免 bandit 优选其他臂
——这在验证特定节点行为时是必需的（否则会误以为"没命中"，实为被优选臂抢走）。

### 遥测落地端静默丢数据：怎么发现、怎么修（OPT-R15）

**问题（实测复现，非推演）：** `REDIS_URL` 少写密码 ⇒ 遥测**静默丢光**，而网关照常服务、
指标上也看不出异常。当时只有翻日志才发现，且报错原文 `Protocol error: unauthenticated
multibulk length` **看着像 ClickHouse 错误，其实是 Redis 协议错误**——第一直觉必然查错方向。

**现在可编程察觉**（`/metrics`，`backend` = `redis` | `clickhouse`）：

| 指标 | 含义 |
|---|---|
| `telemetry_sink_up{backend}` | 最近一次写入尝试成功=1／失败=0 |
| `telemetry_sink_failures_total{backend}` | 写入失败次数（累计故障史，恢复后**不**清零） |
| `telemetry_sink_ack_failures_total` | Redis Stream ACK 操作失败或确认数少于请求数的次数；消息可能重投，ClickHouse 已插入的数据可能重复 |
| `telemetry_sink_last_ok_unixtime_seconds{backend}` | 最近一次**成功**写入的 Unix 秒；`0` = 试过但从未成功 |
| `telemetry_dropped_total` | 因落地失败而丢弃的事件数（原有指标） |

**三条告警**（`deploy/prometheus/rules.yml`，已过 `tools/check_promql_metrics.py` 校验）：

- `TelemetrySinkDown`（critical，2m）——`telemetry_sink_up == 0`。持续 2m 才报，过滤单次毛刺。
- `TelemetrySinkNeverSucceeded`（critical，10m）——`last_ok == 0`。比 Down 更严重：
  不是「曾经好过现在坏了」，而是「从上线起就没通过」。
- `TelemetrySinkStale`（warning，5m）——`up=1` 但 10 分钟无成功写入（假活/挂起）。
  表达式里的 `> 0` 用于排除「一次都没成功」，否则会与上一条重复误报。

**两点口径要记住：**

1. **序列懒出现**：未配置/未跑过的落地端**不渲染样本行**（而非渲染 `up=0`），
   所以「ClickHouse 压根没配」的部署不会被 Down 规则误伤。告警的默认状态是"沉默"，不是"一片红"。
2. **两级互相独立**：Redis 好、ClickHouse 坏时 `backend="redis"` 仍为 1，只有 CH 那条转 0。
   `TelemetryStreamBacklogHigh` 依赖 `redis_exporter`（compose 里 profile 门控，未接时静默不发），
   本组只依赖网关 `/metrics`、**默认可用**，是它的兜底。

**按 backend 排查：**

- `redis`：查 `REDIS_URL` 是否含密码。**Redis 密码是容器启动参数** `--requirepass`，
  **不在容器环境变量里** —— `docker inspect --format '{{range .Config.Env}}' <c>` 查不到，
  只能读 `.Config.Cmd`（`docker inspect <c> --format '{{.Config.Cmd}}'`）。这是最容易踩的诊断陷阱。
- `clickhouse`：查 `CLICKHOUSE_USER` / `CLICKHOUSE_PASSWORD` / `CLICKHOUSE_DB`；
  也可能是容器只是 Exited（`docker start ipproxy-clickhouse`）。
- 两级都 0：优先怀疑网络/凭据根本没配对，而不是网关问题。

**为什么序列化失败不算落地端不健康**：JSON 序列化失败是网关自己的 bug，标到
Redis/ClickHouse 上会把责任指错方向，也无法靠改依赖解决——故只有**真正与依赖交互**
成功/失败才更新 `telemetry_sink_up`。

- Windows 传 JSON 给 redis-cli 会丢引号：用 `log/redis_inject.py`（raw RESP）。
- OPT-R4 C5/C6 凭据：复制 `.env.example` 为 `.env` 后改密码；`tools/ipp.ps1` 自动加载（CI/显式 env 优先）；compose 用 `${VAR:-缺省}` 引用。依赖端口只绑回环（6379/8123/9090/3000），局域网直达已封。
- Live 测试（`cargo test -- --ignored`）需带密环境：`$env:REDIS_URL="redis://:xxx@127.0.0.1:6379/"`＋`$env:CLICKHOUSE_PASSWORD="xxx"`（与 .env 同值）；CI 用无密 service 走缺省。
- OPT-R4 C12 备份恢复：`tools/backup.ps1` 产出 `backup/<stamp>/`（redis-dump.rdb＋ch-telemetry-freeze＋clickhouse-data.tar＋grafana-data.tar）。备份口径：Redis 先 BGSAVE 再拷 `dump.rdb`→`redis-dump.rdb`；CH 先 `ALTER TABLE proxy.proxy_telemetry_log FREEZE`→拷 `shadow/<N>` 为 `ch-telemetry-freeze`→`UNFREEZE WITH NAME` 清理（File BACKUP 需服务端白名单，本镜像未配故不用），另加 `clickhouse-data.tar` 卷 tar 全量兜底；Grafana 卷 tar 为 `grafana-data.tar`。恢复：停服（`ipp.ps1 stop`＋`compose stop`）→ 双 tar 回放（`clickhouse-data.tar`/`grafana-data.tar` 解回各自具名卷；rdb→`ipproxy-redis:/data/dump.rdb`；`ch-telemetry-freeze` 按需拷回）→ 起服＋副本表验行数（建临时表对行数再换名，不碰生产表）＋`SELECT count()` 对账。演练建议：季度一次。
- D2 局域网敞口声明：`GATEWAY_ADDR` 缺省 `127.0.0.1:8916`（D3 已收紧；此前 `0.0.0.0:8916` 局域网可直达）。多机用 WireGuard 组网后绑 WG 地址（如 `GATEWAY_ADDR=10.8.0.1:8916`），密钥走 WG，不改网关代码；容器场景显式覆写 `0.0.0.0:8916`（见 compose）。D3 破坏性收紧（REQUIRE_API_KEY 默认 1＋监听收 127.0.0.1）已按拍板执行（步骤 27），回退置 `REQUIRE_API_KEY=0`＋`GATEWAY_ADDR=0.0.0.0:8916`。

---

## 第三方数据署名 / Third-Party Data Attribution

> **何时适用：** 一旦你在部署中启用了 GeoLite2（即设置了 `GEOIP_MMDB_PATH` 并加载了
> `.mmdb` 文件），**必须**把下面的署名随部署一并提供。GeoLite2 数据库**不在本仓库内**，
> 需自行从 MaxMind 获取，署名义务发生在**使用方**。
>
> **为何单列一节：** `docs/OPEN-SOURCE.md` 曾声明「OPERATION 有署名行」，但本文件
> 此前**只有 GeoLite2 的操作步骤、没有任何署名**（OPT-R10 实测发现并补齐）。
> GeoLite2 采用 **CC BY-SA 4.0**，该许可**强制要求署名**（Attribution 4.0
> International §3(a)）——这与其他技术债不同，它是**法律风险**而非工程问题。

### GeoLite2（使用即须附带）

```
This product includes GeoLite2 data created by MaxMind, available from
https://www.maxmind.com.

GeoLite2 Endpoints / GeoLite2 City databases are provided under the
Creative Commons Attribution-ShareAlike 4.0 International License (CC BY-SA 4.0):
https://creativecommons.org/licenses/by-sa/4.0/

Copyright © MaxMind, Inc.
```

署名四要素对照（CC BY-SA 4.0 §3(a) 要求）：

| 要素 | 本项目对应内容 |
|---|---|
| 提供者署名 | `Copyright © MaxMind, Inc.` |
| 许可名称与链接 | `CC BY-SA 4.0` ＋ `https://creativecommons.org/licenses/by-sa/4.0/` |
| 免责声明 | MaxMind 官方站点（数据「AS IS」，无担保） |
| 数据来源 | `https://www.maxmind.com` |

**建议的提供方式**（任选其一，或多种并行）：

- 部署环境可见处（如本机 `data/` 目录内放一份 `ATTRIBUTION.txt`）；
- 你的产品/服务对外的「开源许可 / 数据来源」页面；
- 对外分发的二进制/容器镜像的 labels 与文档。

**不要做的事：** 不要移除本节，也不要把 GeoLite2 数据库提交进本仓库
（`.gitignore` 的 `data/` 已覆盖；数据库需 MaxMind 账号与 license key 获取）。
自动更新脚本 `deploy/geoip_update.py` 只负责下载，**不负责也不应该**自动注入署名
到你的对外物料——那是部署方的义务。

---

## 方法论底座说明（不随本仓库分发）

`banyan-skills` 是本项目采用的「先落库再执行」方法底座，**位于独立仓库**
（`https://github.com/AiToByte/Banyan`），**不随本仓库分发**（被 `.gitignore`
排除，非 git submodule）。它只提供工作流规范文档，不含任何运行时代码——
**本仓库的构建、测试、部署均不依赖它**。若需查阅该方法论，请另行 clone；
本仓库的实现与文档不因它缺失而受影响。
