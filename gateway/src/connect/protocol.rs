use super::{CONNECT_IO_TIMEOUT, MAX_CONNECT_HEADER_BYTES};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 已验证的 CONNECT 目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectTarget {
    /// 域名、IPv4 或去掉方括号的 IPv6 字面量。
    pub host: String,
    /// 目标端口，0 不允许。
    pub port: u16,
}

/// 解析 RFC 9112 authority-form；拒绝 URI、路径、userinfo 和未加括号的 IPv6。
pub fn parse_connect_authority(value: &str) -> Result<ConnectTarget, &'static str> {
    if value.is_empty()
        || value.trim() != value
        || value.bytes().any(|byte| byte.is_ascii_control())
        || value.contains(['/', '?', '#', '@'])
    {
        return Err(
            "CONNECT target must be an authority without path, query, fragment, or userinfo",
        );
    }

    let (host, port_text) = if let Some(rest) = value.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or("CONNECT IPv6 target has no closing bracket")?;
        let host = &rest[..end];
        let port = rest[end + 1..]
            .strip_prefix(':')
            .ok_or("CONNECT IPv6 target must include a port")?;
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("CONNECT bracketed host must be a valid IPv6 address");
        }
        (host, port)
    } else {
        let (host, port) = value
            .rsplit_once(':')
            .ok_or("CONNECT target must include host and port")?;
        if host.is_empty() || host.contains(':') {
            return Err("CONNECT IPv6 targets must use brackets");
        }
        (host, port)
    };
    if host.is_empty() || port_text.is_empty() || host.contains(['[', ']']) {
        return Err("CONNECT target host or port is empty");
    }
    let port = port_text
        .parse::<u16>()
        .map_err(|_| "CONNECT target port must be in 1..=65535")?;
    if port == 0 {
        return Err("CONNECT target port must be in 1..=65535");
    }
    if host
        .bytes()
        .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err("CONNECT target host contains whitespace or control characters");
    }
    Ok(ConnectTarget {
        host: host.to_string(),
        port,
    })
}

/// HTTP/1.1 CONNECT 头部解析结果；头后字节必须原样交给隧道。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ConnectRequest {
    pub(super) target: ConnectTarget,
    pub(super) api_key: Option<String>,
    pub(super) country: Option<String>,
    pub(super) tier: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) proto: Option<String>,
    pub(super) prefetched: Vec<u8>,
}

/// 解析完整 CONNECT 请求头，并保留同一 TCP 读取中多带出的隧道数据。
pub(super) fn parse_connect_request(wire: &[u8]) -> Result<ConnectRequest, &'static str> {
    let header_end = wire
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("incomplete CONNECT header")?;
    let header = std::str::from_utf8(&wire[..header_end]).map_err(|_| "invalid header encoding")?;
    let mut lines = header.split("\r\n");
    let request_line = lines.next().ok_or("missing request line")?;
    let mut parts = request_line.split(' ');
    if parts.next() != Some("CONNECT") {
        return Err("only CONNECT is supported");
    }
    let authority = parts.next().ok_or("missing CONNECT authority")?;
    if parts.next() != Some("HTTP/1.1") || parts.next().is_some() {
        return Err("only HTTP/1.1 CONNECT is supported");
    }
    let target = crate::gateway::parse_connect_target(authority)?;
    let mut api_key = None;
    let mut country = None;
    let mut tier = None;
    let mut session_id = None;
    let mut proto = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("malformed CONNECT header")?;
        if name.parse::<http::header::HeaderName>().is_err() {
            return Err("malformed CONNECT header name");
        }
        // 仅剥离 HTTP OWS；禁止先 trim 掉非法控制字符后再校验。
        let value = value.trim_matches([' ', '\t']);
        if value.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
            return Err("malformed CONNECT header value");
        }
        let slot = if name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("transfer-encoding")
            || name.eq_ignore_ascii_case("expect")
        {
            return Err("CONNECT request framing headers are not supported");
        } else if name.eq_ignore_ascii_case("x-api-key") {
            &mut api_key
        } else if name.eq_ignore_ascii_case("x-proxy-country") {
            &mut country
        } else if name.eq_ignore_ascii_case("x-proxy-tier") {
            &mut tier
        } else if name.eq_ignore_ascii_case("x-proxy-session") {
            &mut session_id
        } else if name.eq_ignore_ascii_case("x-proxy-proto") {
            &mut proto
        } else {
            continue;
        };
        if slot.replace(value.to_string()).is_some() {
            return Err("duplicate CONNECT routing/auth header");
        }
    }
    Ok(ConnectRequest {
        target,
        api_key,
        country,
        tier,
        session_id,
        proto,
        prefetched: wire[header_end + 4..].to_vec(),
    })
}

/// 读取 CONNECT 请求头，任何同批读到的额外字节均作为预读隧道数据保留。
pub(super) async fn read_connect_request<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> Result<ConnectRequest, (u16, &'static str)> {
    let mut wire = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "CONNECT header read failed"))?;
        if read == 0 {
            return Err((400, "client closed before CONNECT header completed"));
        }
        wire.extend_from_slice(&chunk[..read]);
        if let Some(header_end) = wire.windows(4).position(|window| window == b"\r\n\r\n") {
            if header_end + 4 > MAX_CONNECT_HEADER_BYTES {
                return Err((431, "CONNECT header too large"));
            }
            return parse_connect_request(&wire).map_err(|_| (400, "invalid CONNECT request"));
        }
        if wire.len() >= MAX_CONNECT_HEADER_BYTES {
            return Err((431, "CONNECT header too large"));
        }
    }
}

/// 经 HTTP 正向代理发送 CONNECT；节点 TLS 目前明确不支持，不能明文误连 443。
pub(super) async fn connect_http_upstream(
    node: &crate::model::ProxyNode,
    target: &ConnectTarget,
) -> Result<(tokio::net::TcpStream, Vec<u8>), (u16, &'static str)> {
    if crate::gateway::is_tls_for_node(node) {
        return Err((502, "TLS HTTP proxy nodes are not supported by CONNECT"));
    }
    let mut upstream = tokio::net::TcpStream::connect((node.ip.as_str(), node.port))
        .await
        .map_err(|_| (502, "HTTP proxy TCP connection failed"))?;
    let authority = if target.host.contains(':') {
        format!("[{}]:{}", target.host, target.port)
    } else {
        format!("{}:{}", target.host, target.port)
    };
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let (Some(username), Some(password)) = (&node.username, &node.password) {
        let credentials = B64.encode(format!("{username}:{password}"));
        request.push_str(&format!("Proxy-Authorization: Basic {credentials}\r\n"));
    }
    request.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
    upstream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| (502, "HTTP proxy CONNECT write failed"))?;

    let mut response = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let mut consumed = 0;
    loop {
        if let Some(end) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            consumed += end + 4;
            if consumed > MAX_CONNECT_HEADER_BYTES {
                return Err((502, "HTTP proxy response header too large"));
            }
            let status = parse_upstream_status(&response[..end])?;
            if (200..300).contains(&status) {
                return Ok((upstream, response[end + 4..].to_vec()));
            }
            // 1xx 不是最终响应；总头部预算同时限制连续 informational 响应。
            if !(100..200).contains(&status) || status == 101 {
                return Err((502, "HTTP proxy rejected CONNECT"));
            }
            response.drain(..end + 4);
            continue;
        }
        if consumed + response.len() >= MAX_CONNECT_HEADER_BYTES {
            return Err((502, "HTTP proxy response header too large"));
        }
        let read = upstream
            .read(&mut chunk)
            .await
            .map_err(|_| (502, "HTTP proxy response read failed"))?;
        if read == 0 {
            return Err((502, "HTTP proxy closed before CONNECT response"));
        }
        response.extend_from_slice(&chunk[..read]);
    }
}

/// 校验上游状态行及字段语法；只把合法 HTTP/1.x 的三位状态码交给建链逻辑。
pub(super) fn parse_upstream_status(header: &[u8]) -> Result<u16, (u16, &'static str)> {
    let text = std::str::from_utf8(header).map_err(|_| (502, "invalid HTTP proxy response"))?;
    let mut lines = text.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().splitn(3, ' ');
    if !matches!(parts.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err((502, "invalid HTTP proxy version"));
    }
    let code = parts.next().unwrap_or_default();
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) || parts.next().is_none() {
        return Err((502, "invalid HTTP proxy status"));
    }
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or((502, "invalid HTTP proxy header"))?;
        if name.parse::<http::header::HeaderName>().is_err()
            || http::HeaderValue::from_bytes(value.as_bytes()).is_err()
        {
            return Err((502, "invalid HTTP proxy header"));
        }
    }
    code.parse().map_err(|_| (502, "invalid HTTP proxy status"))
}

/// 失败响应统一关闭连接，错误响应后的内容不得进入隧道。
pub(super) async fn write_connect_error<W: AsyncWrite + Unpin>(
    stream: &mut W,
    status: u16,
) -> std::io::Result<()> {
    let reason = match status {
        400 => "Bad Request",
        402 => "Payment Required",
        403 => "Forbidden",
        408 => "Request Timeout",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        _ => "Service Unavailable",
    };
    let response =
        format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    tokio::time::timeout(CONNECT_IO_TIMEOUT, async {
        stream.write_all(response.as_bytes()).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "CONNECT error response timeout",
        )
    })?
}
