# 质量基线（唯一权威来源 / Single Source of Truth）

> 本文件是**测试数字的唯一权威来源**。`README.md`、`docs/FEATURES.md` 等
> 面向读者的文档中的测试数字，必须与本文件一致；一致性由
> `tools/check_doc_consistency.py` 在 CI 中断言。

## 为何要设"唯一权威来源"

历史上这些数字散落在 10+ 个文件里，每次迭代都要手改，**漂移是必然的**：

- 某轮加了测试，`README.md` 忘了改 → 对外声称的质量数字变成假的；
- `CHANGELOG.md` / `TASK_PLAN.md` / `plan/*.md` 里的数字是**历史记录**，
  本来就该保留当时的值，但没人分得清"哪个数字该更新、哪个是史实"。

本文件把两件事分开了：**当前值**写在这里（会变），**历史值**留在历史文件里
（不该变，且 CI 不会去动它们）。

## 当前基线

| 指标 | 值 | 复现命令 |
| ---- | -- | -------- |
| 单元测试通过数 | **526** | `cd gateway && cargo test --locked --all-targets -- --test-threads=1` |
| 单元测试失败数 | **0** | 同上 |
| 忽略测试数 | **11** | 同上 |
| 其中：真 live 测试 | **7** | 需外部依赖（CH/Redis/mock 上游），不进快速门 |
| 其中：串行分配契约测试 | 3 | 需 `--test-threads=1 --include-ignored --exact` |
| release bandit 臂数 | 8 臂均 <200ns | `cargo test --locked --release bandit` |
| Python 静态门 | **22** 个 | `ls tools/check_*.py`（口径：`tools/` 下 `check_*.py` 且已接入 CI） |

### 本轮验证（2026-12-06，Windows）

- 全量 **526 个单测通过、11 个忽略**，Redis 启动集成测试 **11 个通过**。Admin 新增的通用错误响应与日志回归已计入。
- 真实 ClickHouse 24.10.2.80 隔离容器验证了按 trace ID 查回 UTC 毫秒值，未跳过。供应链双扫描通过，原有公告豁免不变。
- 本轮行覆盖率测得 **78.98%**，通过防回退门，仍低于 80% 目标；不调整基线与容差。

### 历史验证（D3 持久化失败回归，Windows）

- 新增、删除和整组调权的落盘失败回归全部通过。全量 **524 个单测通过、11 个忽略**，Redis 启动集成测试 **11 个通过**。
- 格式检查、严格 Clippy 和覆盖率防回退门禁通过。全仓行覆盖率 **79.00%**。

### 历史验证（D4，Windows）

- 单测 **521 通过 / 0 失败 / 11 忽略**，其中新增 3 项 D4 回归。Redis 启动集成测试 **11 通过**，格式化、严格 Clippy 和三项串行分配契约通过。
- 行覆盖率 **78.98%**，低于 80% 目标。D4 新增证据模块的文件覆盖率为 **80.00%**。沿用 1.0 个百分点容差，按实测更新基线。

### 历史验证（2026-12-04，R2，Windows）

- 单测 **518 通过 / 0 失败 / 11 忽略**；Redis 启动集成测试 **11 通过**；三项串行分配契约全部通过。
- 行覆盖率 **78.05%**，低于 80% 目标。按实测更新覆盖率基线，门禁仍保留 1.0 个百分点容差。逐文件变化和未执行的 Linux 发布验证详见[任务图](../plan/2026-12-04-gateway-modularization.md)。

### 历史验证（2026-12-04，R1，Windows）

- 单测 **511 通过 / 0 失败 / 11 忽略**；Redis 启动集成测试 **11 通过**；单独运行的 3 个串行分配契约全部通过。
- 行覆盖率 **77.89%**，通过现有防回退门禁，未达到 80% 目标。Linux release 性能验收尚未执行，详见[任务图](../plan/2026-12-04-gateway-modularization.md)。

### 历史验证（2026-12-04，网关装配拆分，Windows）

- 单测 **508 通过 / 0 失败 / 11 忽略**；`redis_startup` 集成测试 **11 通过 / 0 失败**；单独运行的 3 个串行分配测试全部通过。
- 与 `a3da495` 同环境对照：单测 507 → 508，仅新增 Tokio runtime 交接回归。性能、Linux 信号及外部依赖专项不由这组结果证明，详见[网关模块化任务图](../plan/2026-12-04-gateway-modularization.md)。

### 历史验证（2026-11-27，Windows offline）

- Workspace unit binary: **487 passed / 0 failed / 11 ignored**; `redis_startup` integration: **11 passed / 0 failed**.
- `cargo fmt --manifest-path gateway/Cargo.toml --check`, all-target workspace `cargo check`, strict all-target Clippy, component table, documentation consistency, Admin routes, observability truth and plaintext-credential gates passed.
- Coverage was not remeasured. No current-revision Linux/live SIGTERM/runtime teardown, capacity, alert receiver or rollback tests were run.


**7 个真 live 测试**（依赖外部服务，故默认忽略）：

- `tenant::tests::redis_backend_restore_discovers_unindexed_hashes` (isolated local Redis on port 48173; unique prefix, seeds and deletes only its own keys)
- `analytics::tests::live_insert_and_sla_roundtrip`（需 ClickHouse）
- `analytics::tests::live_trace_id_roundtrip`（需 ClickHouse；OPT-R18 P1-1 的
  「按 trace_id 点查」端到端验证，对应 `docs/OPERATION.md` §4.3）
- `ch_sink::tests::live_pump_once_lands_rows`（需 ClickHouse）
- `ch_sink::tests::live_reclaim_cursor_progresses_and_recovers_held_rows`（需 Redis + ClickHouse；多页 pending、失败 hold 与恢复）
- `circuit_breaker::tests::live_quarantine_persists_and_broadcasts`（需 Redis）
- `telemetry::tests::live_flush_writes_stream`（需 ClickHouse）

**1 个黄金向量生成器**（不是测试，是工具；用 `#[ignore]` 保证常规跑不执行）：

- `bandit::tests::print_replay_parity_vectors`（`cargo test -- --ignored --nocapture` 触发，
  产出 `tools/replay/linucb_parity.json`，供 `tools/check_replay_parity.py` 做跨语言一致性校验）

**3 个串行分配契约测试**（需进程级分配计数器无并行污染）：

- `router::tests::opt_r9_c1_isolated_lookup_does_not_allocate`（隔离查表零分配）
- `gateway::tests::opt_r10_b1_arm_for_hit_path_does_not_allocate`（LinUCB 臂表命中路径零分配）
- `router::tests::opt_r11_b1_pick_weighted_streaming_hit_path_does_not_allocate`（流式加权选路零分配）

后两个由 CI 的 `allocation-contract tests` 步骤**串行**执行，命令形如：

```bash
cargo test --locked --workspace router::tests::opt_r11_b1_pick_weighted_streaming_hit_path_does_not_allocate \
  -- --test-threads=1 --include-ignored --exact
```

三个参数缺一不可，且步骤内会 `grep -q "1 passed"` 兜底——实测踩过：只给
过滤器不给 `--include-ignored`（或用短名配 `--exact`）时，libtest 会静默
`0 passed`，等于这道门没跑。

## 更新流程

改动测试后：

1. 跑全量：`cd gateway && cargo test --locked --workspace`，读 `test result:` 行。
2. 若 `ignored` 数变了，同步更新上面「11 个忽略测试的构成」清单。
3. 更新本文件表格的三个数字。
4. 跑 `python tools/check_doc_consistency.py`，它会把所有活文档的数字与本文件对齐。
5. 在 `EXEC_LOG.md` 记录实测输出。

**不要**手工去改 `CHANGELOG.md` / `TASK_PLAN.md` / `plan/*.md` / `EXEC_LOG.md`
里的历史数字——那些是史实，改了就等于伪造记录。

### 2026-11-24 local restore verification

- Default workspace run: **466 passed / 0 failed / 11 ignored** in the binary unit target; **11 passed / 0 failed** in `redis_startup` integration target (reported separately).
- The ignored tenant Redis regression was explicitly run: **1 passed**, using isolated Docker Redis 7 on loopback port 48173. Covers literal glob prefixes, unindexed discovery, configured index loss, wrong types and orphan-only classification.
- fmt/check/strict Clippy passed. Coverage was not remeasured: this toolchain lacks `llvm-tools-preview`; the historical coverage baseline is not a measurement of this diff.
- No remote Linux/SIGTERM/capacity tests were run for this slice.
