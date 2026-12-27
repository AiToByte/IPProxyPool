use super::RegistryError;
use crate::model::{canonical_tier, EgressProto, ProxyNode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 默认持久化路径（相对进程工作目录；`.gitignore` 已忽略 `data/`）。
pub const DEFAULT_NODES_FILE: &str = "data/nodes.json";

/// 文件格式版本。升级格式时必须递增并写迁移逻辑，避免静默误读旧文件。
pub const NODES_FILE_VERSION: u32 = 1;

/// 托管节点上限。防误操作/脚本死循环把内存与文件同时打爆。
pub const MAX_MANAGED_NODES: usize = 10_000;

/// 权重上限（0 = 摘除；100 = 文档口径的满权）。
pub const MAX_WEIGHT: u32 = 100;

/// 保留的 provider 前缀：免费池每轮 `replace_vendor_nodes("free-", ...)`
/// 会整组重建，控制面写进去也会被静默洗掉。
pub const RESERVED_PROVIDER_PREFIX: &str = "free-";

/// provider 是否属于免费池供给线（前缀判定）。
///
/// **唯一真源**：本函数与 [`RESERVED_PROVIDER_PREFIX`] 同文件，调用方不得就地
/// 写 `"free-"` 字面量——否则“探测抽样把付费节点当免费节点抽样”“免费档凭据
/// 护栏漏判”这类错误不会有任何编译期提示。
///
/// 用 `starts_with` 而非相等：provider 形如 `free-geonode`。
/// 不带连字符的 `"freeproxy"` 会被判为**付费**（全量探测）——这是安全方向：
/// 宁可多探测，不可漏探测 SLA 节点。
pub fn is_free_provider(provider: &str) -> bool {
    provider.starts_with(RESERVED_PROVIDER_PREFIX)
}

const MAX_PROVIDER_BYTES: usize = 64;
const MAX_USERNAME_BYTES: usize = 256;
const MAX_PASSWORD_BYTES: usize = 512;

/// 磁盘格式。`version` 必填：缺失/不匹配即视为配置损坏，启动失败。
#[derive(Debug, Serialize, Deserialize)]
struct NodesFile {
    version: u32,
    nodes: Vec<PersistedNode>,
}

/// 单个节点的磁盘表示。
///
/// 刻意**不存** `addr`（由 ip+port 派生，存了就有不一致风险）与 `exit_ip`
/// （FullCheck 运行时发现值，不属于运维意图）。
#[derive(Debug, Serialize, Deserialize)]
struct PersistedNode {
    ip: String,
    port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    country: String,
    tier: String,
    provider: String,
    weight: u32,
    #[serde(default = "default_proto_str")]
    proto: String,
}

fn default_proto_str() -> String {
    "http".to_string()
}

fn proto_str(proto: EgressProto) -> &'static str {
    match proto {
        EgressProto::Http => "http",
        EgressProto::Socks5 => "socks5",
        EgressProto::Socks4 => "socks4",
    }
}

impl From<&ProxyNode> for PersistedNode {
    fn from(n: &ProxyNode) -> Self {
        Self {
            ip: n.ip.clone(),
            port: n.port,
            username: n.username.clone(),
            password: n.password.clone(),
            country: n.country.clone(),
            tier: n.tier.clone(),
            provider: n.provider.clone(),
            weight: n.weight,
            proto: proto_str(n.proto).to_string(),
        }
    }
}

impl PersistedNode {
    fn to_node(&self) -> Result<ProxyNode, RegistryError> {
        let proto = EgressProto::from_token(&self.proto).ok_or_else(|| {
            RegistryError::Validation(format!(
                "proto {:?} is not one of http/socks5/socks4",
                self.proto
            ))
        })?;
        let node = ProxyNode::new(
            self.ip.clone(),
            self.port,
            self.username.clone(),
            self.password.clone(),
            self.country.clone(),
            self.tier.clone(),
            self.provider.clone(),
            self.weight,
        )
        .with_proto(proto);
        normalize_and_validate(node)
    }
}

/// 原子写节点文件（**同步、阻塞**，只在 `spawn_blocking` 里调用）。
///
/// 与 `NodeRegistry` 解耦成自由函数的原因：`spawn_blocking` 要求闭包 `'static`，
/// 借用 `&self` 无法跨线程；同时这也让"阻塞 I/O"在类型层面就与 async 代码分离。
pub(super) fn write_nodes_atomic(path: &Path, nodes: &[ProxyNode]) -> Result<(), RegistryError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                RegistryError::Persist(format!("create parent dir {}: {e}", parent.display()))
            })?;
        }
    }

    let file = NodesFile {
        version: NODES_FILE_VERSION,
        nodes: nodes.iter().map(PersistedNode::from).collect(),
    };
    let data = serde_json::to_vec_pretty(&file)
        .map_err(|e| RegistryError::Persist(format!("serialize: {e}")))?;

    let tmp = tmp_path(path);
    write_private_file(&tmp, &data)
        .map_err(|e| RegistryError::Persist(format!("write temp file {}: {e}", tmp.display())))?;

    // 同目录 rename 是原子的；Rust 在 Windows 上走
    // `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，可覆盖已有文件。
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(RegistryError::Persist(format!(
            "atomic rename {} -> {}: {e}",
            tmp.display(),
            path.display()
        )));
    }

    // Unix：fsync 父目录，确保 rename 本身也落盘（崩溃后不丢）。
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }

    Ok(())
}

/// 临时文件名与目标同目录（保证 rename 不跨挂载点）。
///
/// 唯一性用 **pid + 进程内单调序号**，两个维度都要：
///
/// - `pid`：防**多实例**互踩（两个网关进程共用同一个 `NODES_FILE`）。
/// - 序号：防**同进程内并发写**互踩。只用 pid 时，两次并发写会指向同一个
///   临时文件，先完成者的 `rename` 把它搬走，后者随即报
///   `os error 2 (file not found)`——实测踩到过（把 `write_gate` 摘掉后
///   立刻复现）。`write_gate` 确实串行化了写，但**原子写本身不该依赖外部
///   锁才正确**：这层耦合是隐形的，将来任何人加一条新的写路径都会撞上。
fn tmp_path(path: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".tmp.{}.{}", std::process::id(), seq));
    PathBuf::from(s)
}

/// 写临时文件并 fsync；Unix 下权限固定 `0600`（文件含上游代理凭据）。
fn write_private_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;

    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}

/// 读取并校验节点文件。
pub(super) fn load_file(path: &Path) -> Result<Vec<ProxyNode>, RegistryError> {
    let raw = fs::read_to_string(path)
        .map_err(|e| RegistryError::Persist(format!("read {}: {e}", path.display())))?;
    let file: NodesFile = serde_json::from_str(&raw)
        .map_err(|e| RegistryError::Persist(format!("parse {}: {e}", path.display())))?;
    if file.version != NODES_FILE_VERSION {
        return Err(RegistryError::Persist(format!(
            "{}: unsupported version {} (expected {NODES_FILE_VERSION})",
            path.display(),
            file.version
        )));
    }

    let mut out = Vec::with_capacity(file.nodes.len());
    for (i, p) in file.nodes.iter().enumerate() {
        let node = p
            .to_node()
            .map_err(|e| RegistryError::Persist(format!("{}: nodes[{i}]: {e}", path.display())))?;
        out.push(node);
    }
    ensure_unique_and_bounded(&out)?;
    Ok(out)
}

/// 唯一性 + 上限校验（加载 seeds / 文件时用）。
pub(super) fn ensure_unique_and_bounded(nodes: &[ProxyNode]) -> Result<(), RegistryError> {
    if nodes.len() > MAX_MANAGED_NODES {
        return Err(RegistryError::Validation(format!(
            "{} nodes exceed limit {MAX_MANAGED_NODES}",
            nodes.len()
        )));
    }
    let mut seen = HashSet::with_capacity(nodes.len());
    for n in nodes {
        if !seen.insert(n.addr.as_str()) {
            return Err(RegistryError::Duplicate(n.addr.clone()));
        }
    }
    Ok(())
}

/// 归一化 + 全字段校验。返回的节点保证：IPv4、port>0、country 大写两字母、
/// tier 为三档之一、provider 非空且不占 `free-`、weight≤100、凭据成对。
pub(super) fn normalize_and_validate(mut node: ProxyNode) -> Result<ProxyNode, RegistryError> {
    // IP：只接受 IPv4。`ProxyNode.addr` 是 `ip:port` 字符串，IPv6 会产生
    // `::1:8080` 这类歧义；本仓既有节点也全是 IPv4，故如实拒绝而非假装支持。
    let ip = match node.ip.trim().parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.to_string(),
        Ok(std::net::IpAddr::V6(_)) => {
            return Err(RegistryError::Validation(
                "IPv6 is not supported (`addr` is ip:port and would be ambiguous)".to_string(),
            ))
        }
        Err(_) => {
            return Err(RegistryError::Validation(format!(
                "{:?} is not a valid IPv4 address",
                node.ip
            )))
        }
    };
    if node.port == 0 {
        return Err(RegistryError::Validation(
            "port must be in 1..=65535".to_string(),
        ));
    }
    node.ip = ip;
    node.addr = format!("{}:{}", node.ip, node.port);

    let country = node.country.trim();
    if country.len() != 2 || !country.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(RegistryError::Validation(format!(
            "country {country:?} must be 2 ASCII letters (e.g. US)"
        )));
    }
    node.country = country.to_ascii_uppercase();

    let tier = canonical_tier(node.tier.trim());
    if !matches!(tier.as_str(), "datacenter" | "residential" | "mobile") {
        return Err(RegistryError::Validation(format!(
            "tier {tier:?} must be datacenter/residential/mobile (free is managed by FreePool)"
        )));
    }
    node.tier = tier;

    let provider = node.provider.trim();
    if provider.is_empty() {
        return Err(RegistryError::Validation("provider is empty".to_string()));
    }
    if provider.len() > MAX_PROVIDER_BYTES {
        return Err(RegistryError::Validation(format!(
            "provider exceeds {MAX_PROVIDER_BYTES} bytes"
        )));
    }
    if provider.chars().any(char::is_control) {
        return Err(RegistryError::Validation(
            "provider contains control characters".to_string(),
        ));
    }
    if provider.eq_ignore_ascii_case("free")
        || provider
            .to_ascii_lowercase()
            .starts_with(RESERVED_PROVIDER_PREFIX)
    {
        return Err(RegistryError::Validation(format!(
            "provider prefix {RESERVED_PROVIDER_PREFIX:?} is reserved by FreePool"
        )));
    }
    node.provider = provider.to_string();

    if node.weight > MAX_WEIGHT {
        return Err(RegistryError::Validation(format!(
            "weight {} exceeds {MAX_WEIGHT}",
            node.weight
        )));
    }

    match (&node.username, &node.password) {
        (None, None) => {}
        (Some(u), password) => {
            if u.is_empty() {
                return Err(RegistryError::Validation("username is empty".to_string()));
            }
            if u.len() > MAX_USERNAME_BYTES {
                return Err(RegistryError::Validation(format!(
                    "username exceeds {MAX_USERNAME_BYTES} bytes"
                )));
            }
            if let Some(p) = password {
                if p.len() > MAX_PASSWORD_BYTES {
                    return Err(RegistryError::Validation(format!(
                        "password exceeds {MAX_PASSWORD_BYTES} bytes"
                    )));
                }
            }
        }
        (None, Some(_)) => {
            return Err(RegistryError::Validation(
                "password requires username (credentials must be paired)".to_string(),
            ))
        }
    }

    Ok(node)
}

/// `NODES_FILE` 语义（纯函数，便于单测）：
///
/// - 未设置 ⇒ 默认 [`DEFAULT_NODES_FILE`]；
/// - 空串/纯空白 ⇒ `None`（关闭持久化）；
/// - 其它 ⇒ 该路径（trim 后）。
pub fn path_from_env(raw: Option<&str>) -> Option<PathBuf> {
    match raw {
        None => Some(PathBuf::from(DEFAULT_NODES_FILE)),
        Some(s) if s.trim().is_empty() => None,
        Some(s) => Some(PathBuf::from(s.trim())),
    }
}
