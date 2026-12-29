# Admin API 参考 / Admin API Reference

> 双语：中文在前，English after. Bilingual: Chinese first, English second.

所有 `/api/v1/*` 管理端点使用 `X-Admin-Key` 认证。供编排系统使用的 `/livez`、`/readyz` 位于该认证边界之外，具有固定、低基数响应；它们不是 Admin API 的鉴权替代方案。

OpenAPI 3.1 文档由 `utoipa` 自动生成，可在 `GET /api/v1/openapi.json` 获取，供前端、Swagger UI 和后续多语言 SDK 代码生成使用。

---

## 1. 认证 / Authentication

| 头部 | 说明 |
|------|------|
| `X-Admin-Key` | 管理 API 密钥，必须等于环境变量 `ADMIN_API_KEY` |
| `Authorization: Admin <key>` | 等效替代方案，兼容 Bearer 风格 |

**安全边界**：
- `ADMIN_API_KEY` 未设置或为空时，所有 Admin 请求返回 `401 Unauthorized`（fail-closed，不泄露任何节点/租户信息）。
- Admin 服务使用明文 HTTP。默认仅绑定 `127.0.0.1:9092`；不要将非回环监听直接暴露到不受信网络。容器或反代场景应限制在受信私有网络，或在 TLS 终止代理后使用，并确保代理到网关的链路也处于受信网络中。
- Admin Key 与网关 `X-API-Key` 独立，不可互换。

---

## 2. 端点列表 / Endpoints

### GET `/livez` — 进程存活探针（无需认证）

由 Admin HTTP 服务直接响应，不检查 Redis、ClickHouse 或数据面 listener。成功响应仅表示服务仍能处理 HTTP 请求。

**响应**：`200 OK`，JSON `{ "status": "ok", "phase": "live", "reason": "event_loop_responding" }`。

### GET `/readyz` — 流量就绪探针（无需认证）

返回数据面是否可接收流量。尚未通过启动配置、必需 listener 或 required dependency 条件时返回 `503 Service Unavailable`；optional dependency 不可用时返回 `200 OK`，phase 为 `degraded`。Redis 状态每 5 秒检查一次，单次 PING 最长 2 秒；该端点只读取最近状态，不在请求内发起依赖 I/O。

**响应字段**：`status`（`ok`/`unready`）、`phase`、`reason`，后两者使用固定枚举字符串，不包含依赖错误文本或密钥。

**当前边界**：就绪状态在本地 TCP 连接探测到主数据面 listener 接收连接后才置为 ready。可选 CONNECT listener 当前不参与主数据面 ready 判定。进入 `draining` 后，`/readyz` 返回 `503`，`/livez` 在 Admin 仍可响应时返回 `200`。HTTP 与 CONNECT 的入口在观察到 draining 时返回 `503`。监听器关闭后，客户端也可能直接收到连接失败。启动中或必需依赖不可用触发的 `/readyz=503` 目前只用于流量调度。

---

### GET `/api/v1/health` — Admin API 健康检查（兼容端点）

供负载均衡器或监控探活使用。

**响应**：
```json
{ "status": "ok", "service": "ipproxy-pool-admin" }
```

---

### GET `/api/v1/openapi.json` — OpenAPI 3.1 文档

返回整个 Admin API 的 OpenAPI 3.1 JSON 文档。

---

### GET `/api/v1/nodes` — 列举代理节点

**查询参数**：
| 参数 | 类型 | 说明 |
|------|------|------|
| `tier` | string | 过滤档位：`datacenter` / `residential` / `mobile` / `free` |
| `country` | string | 国家码，如 `US` / `JP` / `GB`（大小写不敏感）|
| `proto` | string | 出站协议：`http` / `socks5` / `socks4` |

**响应**：`NodeView[]`（**裸数组**，无包装对象）。

---

### GET `/api/v1/nodes/{addr}` — 节点详情

**路径参数**：`addr` = `ip:port`

**响应**：`NodeView`，未找到返回 `404`。

---

### POST `/api/v1/nodes` — 运行时新增节点（热更新 + 持久化）

新增一个**托管节点**：校验通过后先原子落盘，再应用到实时选路池，下一请求即可命中，无需重启。落盘失败返回 `500` 且内存不变；应用失败会尝试把文件回滚到旧清单。

**请求体**（`AddNodeRequest`）：

```json
{
  "ip": "203.0.113.10",
  "port": 8080,
  "country": "US",
  "tier": "residential",
  "provider": "vendor-a",
  "weight": 100,
  "proto": "http",
  "username": "optional-user",
  "password": "optional-pass"
}
```

**字段约束**：

| 字段 | 必填 | 约束 |
|------|------|------|
| `ip` | 是 | **仅 IPv4**（IPv6 的 `ip:port` 有歧义，明确拒绝）|
| `port` | 是 | `1..=65535` |
| `country` | 是 | 两个 ASCII 字母；落盘前归一为大写 |
| `tier` | 是 | `datacenter` / `residential` / `mobile`（`free` 由免费池管理，拒绝）|
| `provider` | 是 | 非空、≤64 字节、无控制字符；**不得**为 `free` 或以 `free-` 开头 |
| `weight` | 否 | `0..=100`，缺省 100（0 = 摘除）|
| `proto` | 否 | `http` / `socks5` / `socks4`，缺省 `http` |
| `username` / `password` | 否 | 必须**成对**出现；都省略即无认证 |
| `addr` | — | 服务端由 `ip:port` 派生，不接受客户端指定 |

**响应**：`201 Created` + 归一化后的 `NodeView`（`country` 已大写、`addr` 已重建）。

**冲突**：与实时池中任意节点同 `addr`（含免费池 `free-*` 与 `TEST_POOL_NODES` 注入）返回 `409`。

**容量**：托管节点上限 10000，超出返回 `400`。

---

### DELETE `/api/v1/nodes/{addr}` — 运行时删除托管节点

删除一个**托管节点**：先原子落盘（从持久化清单移除），成功后再从实时池移除；重启后仍不存在。

**响应**：`200 OK`

```json
{ "addr": "203.0.113.10:8080", "removed": true }
```

**不可删除的节点（`409` + 可执行建议）**：

- 免费池 `free-*`：每轮 merge 会重建，删了很快回来。要用
  `PATCH /api/v1/nodes/{addr}/weight` 把权重改为 `0` 摘除（免费节点是运行时策略，
  不写入托管文件）。
- `TEST_POOL_NODES` 注入：测试通道，不在托管清单、不持久化，重启即消失。

节点本身不存在时返回 `404`。落盘或应用失败时返回通用 `500`。落盘失败时不发布路由；落盘成功但应用失败时，服务端尝试恢复旧文件。若回滚也失败，内存与文件可能不一致，详情见服务端日志。

---

### PATCH `/api/v1/nodes/{addr}/weight` — 运行时调整节点权重

按该节点所属的 `provider + country` 维度整组调权（与 `router::adjust_vendor_weight` 口径一致），生效于下一轮选路，无需重启网关。

**请求体**：

```json
{ "weight": 100 }
```

**约束与持久化**：

- 范围 `0..=100`（`0` = 摘除），越界返回 `400`。
- 命中**托管节点**时，新权重会同步写入 `NODES_FILE`——把坏节点调成 `0` 后重启仍然不会复活。
- `free-*` / `TEST_POOL_NODES` 节点只改运行时（自动调权与免费池策略不落盘）。
- 没有命中任何托管节点时不写文件（避免无意义 fsync）。

**响应**：调权后的 `NodeView`，未找到返回 `404`。

---

### POST `/api/v1/nodes/{addr}/quarantine` — 隔离节点

将该节点所在国家/地区出口置入隔离表，TTL 秒后自动恢复（TTL 上限 24h，超限自动钳制）。

**请求体**：
```json
{ "ttl_secs": 600 }
```

**响应**：`NodeView`，未找到返回 `404`。

---

### DELETE `/api/v1/nodes/{addr}/quarantine` — 解除节点隔离

按 POST 隔离时的同一 `(country, ip)` 口径**精确解除**隔离条目（与写入侧共用域名归一化逻辑，大小写/端口变体命中同一条目）；解除后空内层连同外层域一并回收。

**幂等**：未隔离过 / 已被后台 sweep 清掉的条目也返回 `200`（目标态一致，客户端无需区分）。节点不存在返回 `404`。

**响应**：`NodeView`。

---

### GET `/api/v1/tenants` — 列举所有租户摘要

**响应**：`TenantSummary[]`（**裸数组**，无包装对象）。

---

### GET `/api/v1/tenants/{tenant_id}` — 租户详情

**路径参数**：`tenant_id` = 非敏感租户 ID。响应不包含租户 API Key。

**响应**：`TenantDetail`，未找到返回 `404`。

---

### PATCH `/api/v1/tenants/{tenant_id}/balance` — 修改租户余额 (USD)

写入即生效（`AtomicF64` 原子写）：欠费门（`balance <= 0` 拒付）下一帧读取即见新值，无需重启。使用非敏感 `tenant_id` 定位租户。

**请求体**：
```json
{ "balance_usd": 100.0 }
```

**约束**：
- 有限负数允许（扣减 / 罚金语义）；
- `NaN` / `±Infinity` 返回 `400`（会绕过欠费门并永久污染账务）。

**响应**：更新后的 `TenantDetail`，未找到返回 `404`。

---

### PATCH `/api/v1/tenants/{tenant_id}/active` — 启用/禁用租户

**请求体**：
```json
{ "active": true }
```

**响应**：更新后的 `TenantDetail`，未找到返回 `404`；进入 shutdown drain 后拒绝变更并返回 `503`。Admin tenant mutation shares the runtime admission barrier with data-plane requests, so accepted updates remain visible to the quiescence waiter until their dirty version has been recorded.

---

### GET `/api/v1/freepool/summary` — 免费池供给快照

水位包括 `nodes_total`（符合 Registry TTL/backoff/Elite 过滤并发布的免费节点数）、`registry_entries`（Registry 原始条目数）、`positive_weight_nodes`（发布快照中权重非零的节点数）和 `published_at`。正权重数仍不保证特定协议、国家、目标或主动健康过滤后的请求成功。`dry` 表示当前正权重发布节点数为零。其余字段包括协议分布、质检累计、来源抓取状态与产出、匿名度、来源熔断、intake 截断、基线失败及容量淘汰。

**响应**：`FreePoolSnapshot`

---

### GET `/api/v1/freepool/sources` — 各源免费池产出明细

**响应**：`FreePoolSourceStat[]`（裸数组）。`verify` 结果按 result 全局汇总，不按源拆分。

---

### GET `/api/v1/freepool/autotune` — 免费池自动调权状态

**响应**：
```json
{ "enabled": false, "boost_percent": 100, "dry": false }
```

`dry = true` 表示没有正权重的已发布免费节点，不代表注册表原始条目数为零。

---

### POST `/api/v1/freepool/autotune` — 更新免费池自动调权

字段缺省则不改。统一按**最终**开关/因子应用：开启时付费节点权重立即上调（基准权重 × 因子，`clamp(1, 200)`），关闭时还原满权（因子按 100 处理）。因子入参会钳制到 `1..500`。

**请求体**：
```json
{ "enabled": true, "boost_percent": 250 }
```

**响应**：应用后的 `AutotuneStatus`

---

### GET `/api/v1/circuit` — 断路器与隔离状态快照

熔断触发计数（429/403/502/504 分状态）、LinUCB 分档强制探索总次数、隔离域数（外层）/ 隔离节点数（内层）。

**响应**：`BreakerSnapshot`

---

## 3. 数据模型 / Data Models

### NodeView

| 字段 | 类型 | 说明 |
|------|------|------|
| `addr` | string | `ip:port` |
| `ip` | string | 节点 IP |
| `port` | integer | 端口 |
| `tier` | string | 档位：`datacenter` / `residential` / `mobile` / `free` |
| `country` | string | 国家码 |
| `provider` | string | 供应商标识 |
| `weight` | integer | 选路权重 |
| `proto` | string | 出站协议：`Http` / `Socks5` / `Socks4` |
| `exit_ip` | string\|null | 真实 egress 出口 IP（FreePool FullCheck 实测）|

### AddNodeRequest

| 字段 | 类型 | 必填 | 说明 |
|------|------|------|------|
| `ip` | string | 是 | IPv4 地址 |
| `port` | integer | 是 | 1..65535 |
| `country` | string | 是 | 两个字母国家码（归一为大写）|
| `tier` | string | 是 | `datacenter` / `residential` / `mobile` |
| `provider` | string | 是 | 供应商标识（不得占用 `free-` 前缀）|
| `weight` | integer | 否 | 0..100，缺省 100 |
| `proto` | string | 否 | `http` / `socks5` / `socks4`，缺省 `http` |
| `username` / `password` | string | 否 | 成对出现；都省略即无认证 |

### RemoveNodeResponse

| 字段 | 类型 | 说明 |
|------|------|------|
| `addr` | string | 被删除节点的 `ip:port` |
| `removed` | boolean | 成功时为 `true` |

### TenantSummary / TenantDetail

`TenantSummary` / `TenantDetail` 均不返回租户 API Key。详情、余额和启停操作使用非敏感 `tenant_id`；API Key 只用于数据面鉴权。

| 字段 | 类型 | 说明 |
|------|------|------|
| `tenant_id` | string | 租户 ID |
| `key_id` | string | 由租户 Key 派生的不可逆短 ID，不可用于鉴权 |
| `is_active` | boolean | 是否启用 |
| `qps` | integer | 限流 QPS |
| `max_concurrency` | integer | 最大并发 |
| `in_flight` | integer | 当前并发数 |
| `total_bytes` | integer | 累计输出字节 |
| `balance_usd` | number | 余额（美元）|

### FreePoolSnapshot

| 字段 | 类型 | 说明 |
|------|------|------|
| `nodes_total` | integer | 当前通过 Registry 过滤并发布的免费节点数（保留字段）|
| `registry_entries` | integer \| null | Registry 条目数；首次发布前为 `null` |
| `positive_weight_nodes` | integer \| null | 发布快照中权重非零数；不是逐请求可用保证 |
| `published_at` | integer \| null | 最近路由快照发布时间，Unix 秒 |
| `dry` | boolean | 没有正权重发布节点时为 `true` |
| `verify` | `VerifyStat[]` | 质检结果汇总：`pass` / `tcp_fail` / `full_fail` / `geo_fail` |
| `by_proto` | `ProtoStat[]` | 按出站协议分布：`http` / `socks5` / `socks4` |
| `sources` | `FreePoolSourceStat[]` | 各源产出与抓取明细 |
| `anonymity` | `AnonymityStat[]` | 匿名度分级：`elite` / `anonymous` / `transparent` / `unknown` |
| `suspended` | `SuspendedStat[]` | 源站熔断状态 |
| `intake_capped` | integer | 进检截断丢弃累计 |
| `baseline_fail` | integer | 基线不可达降级轮次 |
| `evicted` | integer | 容量淘汰累计 |

### FreePoolSourceStat

| 字段 | 类型 | 说明 |
|------|------|------|
| `source` | string | 源名称 |
| `yield_total` | integer | 抓取产出节点数 |
| `elite_total` | integer | Elite 节点数（`elite/yield` 近似该源出货质量）|
| `fetch_ms_sum` | integer | 抓取耗时和（ms，用于前端算均值）|
| `fetch_count` | integer | 抓取次数 |
| `refresh` | object \| null | 最近 attempt/confirmed/updated Unix 时间、有限 outcome 与保留行数；304 算成功检查但不算内容变化 |

### AutotuneStatus / AutotuneRequest

| 字段 | 出现于 | 类型 | 说明 |
|------|--------|------|------|
| `enabled` | 两者 | boolean | 干旱自动上调付费权重开关 |
| `boost_percent` | 两者 | integer | 付费权重上调因子（百分比，100=满权，入参钳制 1..500）|
| `dry` | 仅 Status | boolean | 免费池当前是否干旱 |

### BreakerSnapshot / BreakerTriggerStat

| 字段 | 类型 | 说明 |
|------|------|------|
| `breaker_trigger` | `BreakerTriggerStat[]` | 熔断触发计数（per status：429/403/502/504）|
| `bandit_exploration` | integer | LinUCB 分档强制探索总次数（tier_quota 强制选路）|
| `quarantine_domains` | integer | 隔离域数（外层 domain 数）|
| `quarantine_nodes` | integer | 隔离条目总数（内层 `domain:ip` 数）|

`BreakerTriggerStat` = `{ "status": "403", "count": 12 }`。

---

## 4. 错误响应 / Error Response

**所有非 2xx 响应的 body 一律是统一 JSON 错误体**（与 OpenAPI `ErrorResponse` schema 一致）：

```json
{ "error": "错误描述", "code": 401 }
```

| 状态码 | 场景 | 说明 |
|--------|------|------|
| `401` | 认证失败 | 缺失/错误 `X-Admin-Key`，或 `ADMIN_API_KEY` 未配置。**错误文案刻意不区分「未配置」与「不对」**（fail-closed，不给探测者区分信号）|
| `404` | 资源不存在 | 节点/租户；未匹配路径同样返回本形状（fallback）|
| `400` | 请求体/字段非法 | 非 JSON / 字段类型错；节点字段越界（IP/端口/国家码/tier/provider/weight/凭据）；`balance_usd` 非有限值（NaN/±Infinity）|
| `409` | 状态冲突 | 新增节点地址已存在；删除免费池 `free-*` 或测试注入节点（不可持久化管理）|
| `500` | 服务端失败 | 节点目录落盘或应用失败统一返回 `{"error":"Internal server error","code":500}`；文件路径和失败阶段仅写入服务端日志 |

未匹配方法（如对只读端点发 DELETE）由 axum 返回 `405`，body 不在统一错误体口径内。

---

## 5. 示例 / Examples

使用 `curl` 调用 Admin API（假设 `ADMIN_API_KEY=ops-secret-key`）：

```bash
# 健康检查
curl -s http://127.0.0.1:9092/api/v1/health \
  -H "X-Admin-Key: ops-secret-key"

# 列举节点
curl -s http://127.0.0.1:9092/api/v1/nodes?tier=free \
  -H "X-Admin-Key: ops-secret-key"

# 新增托管节点（立即生效并写入 NODES_FILE）
curl -s -X POST http://127.0.0.1:9092/api/v1/nodes \
  -H "X-Admin-Key: ops-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"ip":"203.0.113.10","port":8080,"country":"US","tier":"residential","provider":"vendor-a","weight":100,"proto":"http"}'

# 删除托管节点（重启后仍不存在）
curl -s -X DELETE http://127.0.0.1:9092/api/v1/nodes/203.0.113.10:8080 \
  -H "X-Admin-Key: ops-secret-key"

# 调整节点权重（托管节点会同步落盘）
curl -s -X PATCH http://127.0.0.1:9092/api/v1/nodes/1.2.3.4:8080/weight \
  -H "X-Admin-Key: ops-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"weight": 50}'

# 隔离节点 600 秒
curl -s -X POST http://127.0.0.1:9092/api/v1/nodes/1.2.3.4:8080/quarantine \
  -H "X-Admin-Key: ops-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"ttl_secs": 600}'

# 解除节点隔离（幂等，未隔离过也返回 200）
curl -s -X DELETE http://127.0.0.1:9092/api/v1/nodes/1.2.3.4:8080/quarantine \
  -H "X-Admin-Key: ops-secret-key"

# 列举租户
curl -s http://127.0.0.1:9092/api/v1/tenants \
  -H "X-Admin-Key: ops-secret-key"

# 免费池供给快照 / 各源明细 / 自动调权状态
curl -s http://127.0.0.1:9092/api/v1/freepool/summary \
  -H "X-Admin-Key: ops-secret-key"
curl -s http://127.0.0.1:9092/api/v1/freepool/sources \
  -H "X-Admin-Key: ops-secret-key"
curl -s http://127.0.0.1:9092/api/v1/freepool/autotune \
  -H "X-Admin-Key: ops-secret-key"

# 干旱保护：开启自动调权并把付费权重上调到 250%
curl -s -X POST http://127.0.0.1:9092/api/v1/freepool/autotune \
  -H "X-Admin-Key: ops-secret-key" \
  -H "Content-Type: application/json" \
  -d '{"enabled": true, "boost_percent": 250}'

# 断路器与隔离状态快照
curl -s http://127.0.0.1:9092/api/v1/circuit \
  -H "X-Admin-Key: ops-secret-key"

# 获取 OpenAPI 文档
curl -s http://127.0.0.1:9092/api/v1/openapi.json \
  -H "X-Admin-Key: ops-secret-key" | jq .info.title

# 认证失败的统一错误体（401）
curl -s http://127.0.0.1:9092/api/v1/health
# => {"error":"missing or invalid admin key","code":401}
```

---

## 6. 部署注意 / Deployment

- Admin 服务缺省绑定 `127.0.0.1:9092`，可通过环境变量 `ADMIN_ADDR` 覆写。
  容器内必须设为 `0.0.0.0:9092`，否则宿主端口映射无法访问。Admin API 当前是明文 HTTP；非回环绑定只适用于受信私有网络，或由 TLS 终止代理保护且代理到网关的链路也受信的部署。
- 生产环境 **必须** 设置 `ADMIN_API_KEY` 为强随机非空值；未设置或为空时 Admin 请求全部返回 401。
- Admin 服务由网关进程内托管（`tokio::spawn`），随网关一起启停，无需额外进程。

### 节点持久化 / Node Persistence

- 托管节点写入 `NODES_FILE`，缺省 `data/nodes.json`（相对进程工作目录）；
  `NODES_FILE=""` 显式关闭持久化（仅内存，重启即丢）。
- **文件存在即权威**：启动时文件存在就以文件为准，硬编码 seeds 只在文件不存在时使用。
  文件损坏/版本不符会**拒绝启动**（不会静默回退 seeds，避免“以为配置生效”）。
- 写入顺序为「临时文件 + fsync → 原子 rename → 应用到选路池」；跨进程**没有**
  文件锁，同一个 `NODES_FILE` 只能由一个网关进程写。容器部署使用命名卷
  `gateway-data` 挂载 `/app/data`。
- 文件包含上游代理的 `username`/`password` 明文：Unix 下由进程创建为 `0600`；
  Windows 依赖目录 ACL。备份/迁移时按凭据文件对待，不要提交到 Git
  （`.gitignore` 已忽略 `data/`）。
- 免费池 `free-*` 与 `TEST_POOL_NODES` 注入节点**不写入**该文件。

---

## 中文 / English 对照表

| 中文 | English |
|------|---------|
| 管理密钥 | Admin API Key |
| 节点池 | Node Pool |
| 档位 | Tier |
| 权重 | Weight |
| 隔离 | Quarantine |
| 解除隔离 | Lift Quarantine / Unquarantine |
| 自动调权 | Auto Weight Boost / Autotune |
| 免费池 | Free Pool |
| 干旱 | Dry (no free nodes available) |
| 匿名度 | Anonymity Level |
| 质检 | Verification |
| 熔断 | Circuit Break |
| 断路器快照 | Breaker Snapshot |
| 租户 | Tenant |
| 余额 | Balance |
| 启用/禁用 | Active / Disabled |
