//! Tenant persistence backends, codecs, restore, and flush algorithms.
//!
//! This module owns storage mechanics only; the parent module retains the
//! `crate::tenant` facade and TenantManager's public lifecycle methods.

use super::{TenantAccount, TenantManager};
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

// 体积由 `ConnectionManager`（224B）决定，而它在本进程里**只有一个实例**
// （`TenantManager` 是单例），多出来的字节毫无意义；反过来按 clippy 的建议
// 给 `conn` 加一层 `Box`，会让每次 `is_persistent()` 多一次指针跳转——
// 那是每请求都走的热路径。默认建议针对"大量实例"的枚举，与本用法不符。
#[allow(clippy::large_enum_variant)]
pub enum Store {
    /// 进程内（缺省）。重启即丢，与 OPT-R18 之前的行为一致。
    Memory,
    /// Redis 写穿：`TENANT_STORE=redis`。
    Redis {
        conn: redis::aio::ConnectionManager,
        /// key 前缀，实际键为 `{prefix}:{api_key}` 与索引集合 `{prefix}:index`。
        prefix: String,
    },
    /// **测试专用**：进程内记录器，语义等价于 Redis 后端。
    ///
    /// 存在的理由不是"图省事"，而是 CI 与本机都没有 Redis（`ci.yml` 未声明
    /// redis service），而 `flush_dirty` 里真正容易错的是**逐条删脏 / 失败
    /// 保留 / 索引维护**这套算法，不是 `HSET` 的调用语法。没有这个变体，
    /// 算法只能靠肉眼审阅——那正是"看起来对"的代码出事的方式。
    ///
    /// `#[cfg(test)]` 保证它进不了发布产物；同时 `is_persistent` 用穷尽
    /// `match` 而非 `matches!`，将来再加后端时编译器会强制你在这里做决定。
    #[cfg(test)]
    Recording(std::sync::Arc<RecordingBackend>),
}

/// 持久化后端的**动作**抽象。
///
/// 把"怎么存"（Redis 命令 / 测试记录器）与"存什么、何时删脏"分开：后者只写
/// 一遍（`flush_via` / `load_via`），两个后端共用，于是测试覆盖的算法就是
/// 生产跑的算法。
pub trait PersistBackend {
    /// 写入一条记录，并把它登记进索引（保证 `read_all` 下次能枚举到）。
    async fn write(&self, key: &str, rec: &PersistedTenant) -> Result<(), String>;

    /// Discover indexed and unindexed records; preserve decode failures for startup policy.
    async fn read_all(&self) -> Result<PersistedRecords, String>;
}

/// Persisted records returned by a backend, including keys that could not be decoded.
pub struct PersistedRecords {
    pub(super) records: Vec<(String, PersistedTenant)>,
    pub(super) indexed_keys: std::collections::HashSet<String>,
    pub(super) malformed_keys: Vec<String>,
    pub(super) orphan_keys: Vec<String>,
    pub(super) missing_index_keys: Vec<String>,
}

/// Result of restoring configured tenant state.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    pub applied: usize,
    pub configured: usize,
    pub has_persisted_records: bool,
    pub missing_configured_keys: Vec<String>,
    pub malformed_keys: Vec<String>,
    pub orphan_keys: Vec<String>,
}

impl RestoreReport {
    pub fn is_incomplete(&self) -> bool {
        !self.missing_configured_keys.is_empty() || !self.malformed_keys.is_empty()
    }
}

/// `RedisBackend` and the test recorder share this persistence contract.
pub(super) struct RedisBackend {
    pub(super) conn: redis::aio::ConnectionManager,
    pub(super) prefix: String,
}

impl PersistBackend for RedisBackend {
    async fn write(&self, key: &str, rec: &PersistedTenant) -> Result<(), String> {
        // `ConnectionManager` 是 Arc 复用连接的多路复用器，clone 很便宜；
        // 之所以 clone 而不是 `&mut self.conn`：`write` 拿的是 `&self`
        // （多个 key 顺序写时不必持有可变借用）。
        let mut conn = self.conn.clone();
        let hash_key = format!("{}:{key}", self.prefix);
        // MULTI/EXEC prevents interleaving. Redis does not roll back runtime command
        // errors; restore discovery also checks for index/hash inconsistencies.
        let mut pipe = redis::pipe();
        pipe.atomic();
        pipe.hset_multiple(&hash_key, &rec.to_hash()).ignore();
        pipe.sadd(format!("{}:index", self.prefix), key).ignore();
        pipe.query_async::<()>(&mut conn)
            .await
            .map_err(|e| format!("租户状态写回失败（Redis 前缀已隐藏）: {e}"))
    }

    async fn read_all(&self) -> Result<PersistedRecords, String> {
        let mut conn = self.conn.clone();
        let index_key = format!("{}:index", self.prefix);
        let keys: std::collections::HashSet<String> =
            redis::AsyncCommands::smembers(&mut conn, &index_key)
                .await
                .map_err(|e| format!("租户状态索引读取失败: {e}"))?;
        // Redis MATCH interprets glob metacharacters; the configured prefix is literal.
        let key_prefix = format!("{}:", self.prefix);
        let mut pattern = String::with_capacity(key_prefix.len() + 1);
        for ch in key_prefix.chars() {
            if matches!(ch, '*' | '?' | '[' | ']') || ch == char::from(92) {
                pattern.push(char::from(92));
            }
            pattern.push(ch);
        }
        pattern.push('*');
        let mut cursor = 0u64;
        let mut discovered = std::collections::HashSet::new();
        loop {
            let (next, page): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(128)
                .query_async(&mut conn)
                .await
                .map_err(|e| format!("租户状态键扫描失败: {e}"))?;
            cursor = next;
            for redis_key in page {
                let Some(suffix) = redis_key.strip_prefix(&key_prefix) else {
                    continue;
                };
                if suffix != "index" {
                    discovered.insert(suffix.to_string());
                }
            }
            if cursor == 0 {
                break;
            }
        }
        let mut missing_index_keys: Vec<String> = discovered.difference(&keys).cloned().collect();
        missing_index_keys.sort();
        let orphan_keys = missing_index_keys.clone();
        let indexed_keys = keys.clone();
        let mut keys: Vec<String> = keys.into_iter().collect();
        keys.extend(missing_index_keys.iter().cloned());
        keys.sort();
        let mut records = Vec::with_capacity(keys.len());
        let mut malformed_keys = Vec::new();
        for key in &keys {
            let hash_key = format!("{}:{key}", self.prefix);
            let hash: std::collections::HashMap<String, String> =
                match redis::AsyncCommands::hgetall(&mut conn, &hash_key).await {
                    Ok(hash) => hash,
                    Err(error) if error.code() == Some("WRONGTYPE") => {
                        malformed_keys.push(key.clone());
                        continue;
                    }
                    Err(error) => return Err(format!("tenant state read failed: {error}")),
                };
            match PersistedTenant::from_hash(&hash) {
                Some(record) => records.push((key.clone(), record)),
                None => {
                    malformed_keys.push(key.clone());
                    log::warn!(
                        "[Tenant] 租户状态记录无法解析（余额字段缺失或非有限值），保留内存值"
                    );
                }
            }
        }
        Ok(PersistedRecords {
            records,
            indexed_keys,
            malformed_keys,
            orphan_keys,
            missing_index_keys,
        })
    }
}

/// 测试用后端：与 `RedisBackend` 同一套语义，落在进程内。
///
/// `pub` 是 `Store` 是 `pub` 的连带结果（`E0446`：公开枚举的字段类型不能更
/// 私密）。它被 `#[cfg(test)]` 挡在发布产物之外，因此不构成真实 API 面。
#[cfg(test)]
#[derive(Default)]
pub struct RecordingBackend {
    /// `api_key -> hash field -> value`，形态与 Redis hash 完全一致，因此
    /// `from_hash` / `to_hash` 的真实解析路径都会被走到。
    hashes: parking_lot::Mutex<
        std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    >,
    index: parking_lot::Mutex<std::collections::HashSet<String>>,
    /// 模拟写失败（Redis 抖动 / 网络断）。
    pub(super) fail_keys: parking_lot::Mutex<std::collections::BTreeSet<String>>,
    /// 成功写入次数（用于断言"重复 flush 不会重复写"）。
    writes: std::sync::atomic::AtomicUsize,
    pause_writes: AtomicBool,
    write_entered: tokio::sync::Notify,
    resume_writes: tokio::sync::Notify,
}

#[cfg(test)]
impl RecordingBackend {
    pub(crate) fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// 预置一条**原始** hash（可以是坏的），用于验证加载路径对脏数据的容忍。
    pub(super) fn put_raw(&self, key: &str, hash: &[(&str, &str)]) {
        self.index.lock().insert(key.to_string());
        let mut g = self.hashes.lock();
        g.insert(
            key.to_string(),
            hash.iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
    }

    pub(super) fn remove_hash(&self, key: &str) {
        self.hashes.lock().remove(key);
    }

    pub(super) fn remove_index_member(&self, key: &str) {
        self.index.lock().remove(key);
    }

    #[allow(dead_code)]
    pub(super) fn store_hash_without_index(&self, key: &str, hash: &[(&str, &str)]) {
        self.hashes.lock().insert(
            key.to_string(),
            hash.iter()
                .map(|(field, value)| ((*field).to_string(), (*value).to_string()))
                .collect(),
        );
    }

    pub(super) fn store_unindexed_raw(&self, key: &str, hash: &[(&str, &str)]) {
        self.hashes.lock().insert(
            key.to_string(),
            hash.iter()
                .map(|(field, value)| ((*field).to_string(), (*value).to_string()))
                .collect(),
        );
    }

    pub(crate) fn fail_on(&self, key: &str) {
        self.fail_keys.lock().insert(key.to_string());
    }

    pub(crate) fn stored(&self, key: &str) -> Option<std::collections::HashMap<String, String>> {
        self.hashes.lock().get(key).cloned()
    }

    pub(crate) fn writes(&self) -> usize {
        self.writes.load(Ordering::Relaxed)
    }

    pub(crate) fn pause_writes(&self) {
        self.pause_writes.store(true, Ordering::Release);
    }

    pub(crate) async fn wait_until_write_blocked(&self) {
        self.write_entered.notified().await;
    }

    pub(crate) fn resume_writes(&self) {
        self.pause_writes.store(false, Ordering::Release);
        self.resume_writes.notify_one();
    }
}

#[cfg(test)]
impl PersistBackend for RecordingBackend {
    async fn write(&self, key: &str, rec: &PersistedTenant) -> Result<(), String> {
        if self.pause_writes.load(Ordering::Acquire) {
            self.write_entered.notify_one();
            self.resume_writes.notified().await;
        }
        if self.fail_keys.lock().contains(key) {
            return Err("租户状态写回失败（测试注入）".to_string());
        }
        // 守卫在 return 前自然释放，不跨 await（本函数体内无 await）。
        self.index.lock().insert(key.to_string());
        self.hashes
            .lock()
            .insert(key.to_string(), rec.to_hash().into_iter().collect());
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn read_all(&self) -> Result<PersistedRecords, String> {
        let indexed_keys = self.index.lock().clone();
        let snapshot: Vec<(String, std::collections::HashMap<String, String>)> = self
            .hashes
            .lock()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let unindexed_hashes = snapshot
            .iter()
            .map(|(key, _)| key.clone())
            .filter(|key| !indexed_keys.contains(key))
            .collect::<Vec<_>>();
        let mut records = Vec::new();
        let mut malformed_keys = Vec::new();
        let orphan_keys = unindexed_hashes;
        let missing_index_keys = orphan_keys.clone();
        let keys: std::collections::HashSet<_> = indexed_keys
            .iter()
            .chain(missing_index_keys.iter())
            .cloned()
            .collect();
        for key in &keys {
            match snapshot.iter().find(|(stored_key, _)| stored_key == key) {
                Some((_, hash)) => match PersistedTenant::from_hash(hash) {
                    Some(record) => records.push((key.clone(), record)),
                    None => malformed_keys.push(key.clone()),
                },
                None => malformed_keys.push(key.clone()),
            }
        }
        Ok(PersistedRecords {
            records,
            indexed_keys,
            malformed_keys,
            orphan_keys,
            missing_index_keys,
        })
    }
}

/// Redis hash 里的一条租户记录。
///
/// 字段名即 hash field 名。**新增字段必须给默认值**（`from_hash` 里 `?` 缺失
/// 字段时回落），否则升级后读旧记录会整体丢弃——那等于静默清零余额。
#[derive(Debug, Clone, PartialEq)]
pub struct PersistedTenant {
    /// 仅作记录，加载时**不**覆盖配置（`tenant_id` 由 `register_tenant` 决定）。
    pub tenant_id: String,
    /// 同上：qps 在注册时就编译进了 governor 的限流器，事后覆盖会让
    /// "配额"与"限流器"不一致。
    pub qps: u32,
    pub max_concurrency: usize,
    /// 运行期可变状态（会被恢复）。
    pub is_active: bool,
    pub balance_usd: f64,
    pub total_bytes: u64,
}

impl PersistedTenant {
    /// 从内存账户取快照（**必须在 await 之前调用**：`DashMap` 的读守卫不 Send）。
    pub fn from_account(a: &TenantAccount) -> Self {
        Self {
            tenant_id: a.tenant_id.clone(),
            qps: a.qps,
            max_concurrency: a.max_concurrency,
            is_active: a.is_active.load(Ordering::Relaxed),
            balance_usd: a.balance_usd.load(Ordering::Relaxed),
            total_bytes: a.total_bytes.load(Ordering::Relaxed),
        }
    }

    pub(super) fn to_hash(&self) -> Vec<(String, String)> {
        vec![
            ("tenant_id".into(), self.tenant_id.clone()),
            ("qps".into(), self.qps.to_string()),
            ("max_concurrency".into(), self.max_concurrency.to_string()),
            ("is_active".into(), u8::from(self.is_active).to_string()),
            ("balance_usd".into(), self.balance_usd.to_string()),
            ("total_bytes".into(), self.total_bytes.to_string()),
        ]
    }

    /// 解析 Redis hash。**缺字段用默认值，不整体丢弃**。
    ///
    /// 只有 `balance_usd` 解析失败时才返回 `None`：余额是这个记录里唯一
    /// "错了就会算错钱"的字段，宁可当作没有记录（保持内存值）也不能猜。
    /// 其余字段坏了就回落默认，让账户至少还能被识别出来。
    pub(super) fn from_hash(h: &std::collections::HashMap<String, String>) -> Option<Self> {
        let balance_usd: f64 = h.get("balance_usd")?.parse().ok()?;
        if !balance_usd.is_finite() {
            // NaN/±Inf 会绕过欠费门（`NaN <= 0.0` 为 false ⇒ 永不拒付），
            // 与 `set_balance` 的文档注释同一条理由。
            return None;
        }
        Some(Self {
            tenant_id: h.get("tenant_id").cloned().unwrap_or_default(),
            qps: h.get("qps").and_then(|v| v.parse().ok()).unwrap_or(0),
            max_concurrency: h
                .get("max_concurrency")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            is_active: h.get("is_active").map(|v| v == "1").unwrap_or(true),
            balance_usd,
            total_bytes: h
                .get("total_bytes")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        })
    }
}

impl TenantManager {
    /// 加载算法本体（与后端无关，因此测试覆盖的就是生产代码）。
    pub(super) async fn load_via<B: PersistBackend>(
        &self,
        backend: &B,
    ) -> Result<RestoreReport, String> {
        let records = backend.read_all().await?;
        let mut report = RestoreReport {
            configured: self.tenants.len(),
            has_persisted_records: !records.indexed_keys.is_empty()
                || !records.malformed_keys.is_empty()
                || !records.records.is_empty()
                || !records.orphan_keys.is_empty(),
            ..RestoreReport::default()
        };
        let malformed_keys: std::collections::HashSet<String> = records
            .malformed_keys
            .iter()
            .chain(records.missing_index_keys.iter())
            .filter(|key| self.tenants.contains_key(*key))
            .cloned()
            .collect();
        let mut restored_keys = std::collections::HashSet::new();
        let mut orphan_keys: Vec<String> = records
            .indexed_keys
            .iter()
            .chain(records.missing_index_keys.iter())
            .chain(records.malformed_keys.iter())
            .filter(|key| !self.tenants.contains_key(*key))
            .cloned()
            .collect();
        for (key, rec) in records.records {
            let Some(acct) = self.tenants.get(&key).map(|e| e.value().clone()) else {
                orphan_keys.push(key);
                continue;
            };
            if malformed_keys.contains(&key) {
                continue;
            }
            acct.is_active.store(rec.is_active, Ordering::Relaxed);
            acct.balance_usd.store(rec.balance_usd, Ordering::Relaxed);
            acct.total_bytes.store(rec.total_bytes, Ordering::Relaxed);
            restored_keys.insert(key);
            report.applied += 1;
        }
        let existing_state = report.has_persisted_records;
        report.missing_configured_keys = self
            .tenants
            .iter()
            .map(|entry| entry.key().clone())
            .filter(|key| {
                existing_state && !restored_keys.contains(key) && !malformed_keys.contains(key)
            })
            .collect();
        report.missing_configured_keys.sort();
        report.malformed_keys = malformed_keys.into_iter().collect();
        report.malformed_keys.sort();
        report.orphan_keys = orphan_keys;
        report.orphan_keys.sort();
        report.orphan_keys.dedup();
        if !report.orphan_keys.is_empty() {
            log::warn!(
                "[Tenant] ignored {} orphan persisted record(s); no tenants created",
                report.orphan_keys.len()
            );
        }
        if !report.missing_configured_keys.is_empty() {
            log::warn!(
                "[Tenant] configured tenant state is incomplete; {} record(s) remain at defaults",
                report.missing_configured_keys.len()
            );
        }
        Ok(report)
    }

    /// 把脏集写回后端。返回写入成功的条数。
    ///
    /// 失败语义：**逐条删脏**，失败的那条（及其后的）保留在脏集里，下一轮
    /// 重试。不采用"先清空再写"——那样写失败就等于静默丢掉余额更新，而
    /// 接口早已对运维报过成功。
    /// A successful snapshot write is not proof that concurrent updates were flushed.
    pub(crate) fn has_dirty_state(&self) -> bool {
        !self.dirty.is_empty()
    }

    pub async fn flush_dirty(&self) -> Result<usize, String> {
        match &self.store {
            Store::Memory => Ok(0),
            Store::Redis { conn, prefix } => {
                let backend = RedisBackend {
                    conn: conn.clone(),
                    prefix: prefix.clone(),
                };
                self.flush_via(&backend).await
            }
            #[cfg(test)]
            Store::Recording(b) => self.flush_via(b.as_ref()).await,
        }
    }

    /// 串行写回算法。取消或失败不确认版本，下次调用仍会读取并重试最新状态。
    pub(super) async fn flush_via<B: PersistBackend>(&self, backend: &B) -> Result<usize, String> {
        let _flush = self.flush_gate.lock().await;
        // 先捕获版本，再读账户：反序会把“旧值 + 新版本”写出并错误确认新修改。
        // 不跨 await 持有迭代守卫，写入期间数据面可正常标记更新。
        let keys: Vec<(String, u64)> = self
            .dirty
            .iter()
            .map(|e| (e.key().clone(), *e.value()))
            .collect();
        let mut written = 0usize;
        for (key, version) in keys {
            let rec = match self.tenants.get(&key) {
                Some(e) => PersistedTenant::from_account(e.value()),
                None => {
                    self.dirty.remove_if(&key, |_, current| *current == version);
                    continue;
                }
            };
            backend
                .write(&key, &rec)
                .await
                .map_err(|e| format!("{e} (已写 {written} 条)"))?;
            // 比较与删除必须原子完成；先 get 再 remove 会再次引入丢更新窗口。
            self.dirty.remove_if(&key, |_, current| *current == version);
            written += 1;
        }
        Ok(written)
    }
}
