//! Server shortcuts: an instance bound to a multiplayer server, the launch
//! arguments that join it, and the Server List Ping used to show its status.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const DEFAULT_PORT: u16 = 25565;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(8);
/// Largest status response accepted (favicons are base64 PNGs, a few KB).
const MAX_PACKET: usize = 2 * 1024 * 1024;

fn default_true() -> bool {
    true
}

/// The server an instance is bound to, stored as `server` in instance.json.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerBinding {
    /// `host`, `host:port`, `[ipv6]` or `[ipv6]:port`, as the player typed it.
    pub address: String,
    /// Join the server as soon as the game starts.
    #[serde(default = "default_true")]
    pub auto_join: bool,
}

impl ServerBinding {
    /// Trims and validates the address; returns the binding to store.
    pub fn normalized(&self) -> Result<Self> {
        let (host, port) = parse_address(&self.address)?;
        Ok(Self { address: format_address(&host, port), auto_join: self.auto_join })
    }
}

/// Splits `host[:port]` (with `[...]` around IPv6 literals). The port is
/// `None` when the player gave none, so SRV records can still apply.
pub fn parse_address(input: &str) -> Result<(String, Option<u16>)> {
    let input = input.trim();
    if input.is_empty() {
        bail!("請輸入伺服器位址");
    }
    if input.len() > 260 || input.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("伺服器位址格式不正確");
    }
    let parse_port = |p: &str| -> Result<u16> {
        match p.parse::<u16>() {
            Ok(port) if port > 0 => Ok(port),
            _ => bail!("連接埠必須是 1 到 65535 之間的數字"),
        }
    };
    let (host, port) = if let Some(rest) = input.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or_else(|| anyhow!("伺服器位址格式不正確"))?;
        let port = match after {
            "" => None,
            p => Some(parse_port(p.strip_prefix(':').ok_or_else(|| anyhow!("伺服器位址格式不正確"))?)?),
        };
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("IPv6 位址格式不正確");
        }
        (host.to_string(), port)
    } else if input.matches(':').count() > 1 {
        // Bare IPv6 literal without a port.
        if input.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("伺服器位址格式不正確");
        }
        (input.to_string(), None)
    } else if let Some((host, port)) = input.split_once(':') {
        (host.to_string(), Some(parse_port(port)?))
    } else {
        (input.to_string(), None)
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let valid_name = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });
    if !valid_name && host.parse::<IpAddr>().is_err() {
        bail!("伺服器位址格式不正確");
    }
    Ok((host, port))
}

pub fn format_address(host: &str, port: Option<u16>) -> String {
    let host = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
    match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}

/// Looks up `_minecraft._tcp.<host>` the way the game does when no port is
/// given; falls back to the host itself on the default port.
pub async fn resolve(host: &str, port: Option<u16>) -> (String, u16) {
    if let Some(port) = port {
        return (host.to_string(), port);
    }
    if host.parse::<IpAddr>().is_err() {
        if let Some(target) = srv_lookup(host).await {
            return target;
        }
    }
    (host.to_string(), DEFAULT_PORT)
}

async fn srv_lookup(host: &str) -> Option<(String, u16)> {
    let resolver = hickory_resolver::TokioResolver::builder_tokio().ok()?.build();
    let lookup = tokio::time::timeout(CONNECT_TIMEOUT, resolver.srv_lookup(format!("_minecraft._tcp.{host}.")))
        .await
        .ok()?
        .ok()?;
    let record = lookup.iter().min_by_key(|srv| (srv.priority(), std::cmp::Reverse(srv.weight())))?;
    let target = record.target().to_utf8().trim_end_matches('.').to_string();
    (!target.is_empty()).then_some((target, record.port()))
}

/// Extra game arguments that join `binding` on start. 1.20+ clients use Quick
/// Play (which resolves SRV itself); older ones get `--server/--port`, so the
/// SRV record is resolved here.
pub async fn join_arguments(binding: &ServerBinding, quick_play: bool) -> Result<Vec<String>> {
    let (host, port) = parse_address(&binding.address)?;
    if quick_play {
        return Ok(vec!["--quickPlayMultiplayer".into(), format_address(&host, port)]);
    }
    let (host, port) = resolve(&host, port).await;
    Ok(vec!["--server".into(), host, "--port".into(), port.to_string()])
}

// ------------------------------------------------------------------ status --

/// One run of MOTD text with its formatting.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct MotdSpan {
    pub text: String,
    /// `#rrggbb`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub underlined: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub strikethrough: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub obfuscated: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus {
    pub address: String,
    pub version_name: String,
    pub protocol: i64,
    pub players_online: i64,
    pub players_max: i64,
    /// Names from the server's player sample, formatting stripped.
    pub player_sample: Vec<String>,
    pub motd: Vec<MotdSpan>,
    pub motd_text: String,
    /// `data:image/png;base64,...`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    pub latency_ms: u64,
}

/// Server List Ping (1.7+ protocol).
pub async fn ping(address: &str) -> Result<ServerStatus> {
    let (host, port) = parse_address(address)?;
    let display = format_address(&host, port);
    tokio::time::timeout(PING_TIMEOUT, ping_inner(&host, port, display))
        .await
        .map_err(|_| anyhow!("伺服器沒有回應"))?
}

async fn ping_inner(host: &str, port: Option<u16>, display: String) -> Result<ServerStatus> {
    let (target, port) = resolve(host, port).await;
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((target.as_str(), port)))
        .await
        .map_err(|_| anyhow!("連線逾時"))?
        .map_err(|e| anyhow!("無法連線到伺服器：{e}"))?;
    stream.set_nodelay(true).ok();

    // Handshake (next state: status), then status request.
    let mut handshake = vec![];
    write_varint(&mut handshake, 0x00);
    write_varint(&mut handshake, -1);
    write_string(&mut handshake, &target);
    handshake.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut handshake, 1);
    let mut out = framed(&handshake);
    out.extend(framed(&[0x00]));
    let started = Instant::now();
    stream.write_all(&out).await?;

    let packet = read_packet(&mut stream).await?;
    let mut cursor = packet.as_slice();
    if read_varint(&mut cursor)? != 0x00 {
        bail!("伺服器回應格式不正確");
    }
    let json = read_string(&mut cursor)?;
    let mut latency = started.elapsed();

    // Ping/pong for latency; some servers close instead, keep the status time then.
    let mut ping = vec![];
    write_varint(&mut ping, 0x01);
    ping.extend_from_slice(&0x1dea_u64.to_be_bytes());
    let pinged = Instant::now();
    if stream.write_all(&framed(&ping)).await.is_ok() {
        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(3), read_packet(&mut stream)).await {
            latency = pinged.elapsed();
        }
    }

    let value: Value = serde_json::from_str(&json).context("伺服器狀態不是有效的 JSON")?;
    Ok(parse_status(&value, display, latency.as_millis() as u64))
}

pub fn parse_status(value: &Value, address: String, latency_ms: u64) -> ServerStatus {
    let motd = value.get("description").map(motd_spans).unwrap_or_default();
    let motd_text = motd.iter().map(|s| s.text.as_str()).collect::<String>();
    let players = value.get("players");
    let int = |v: Option<&Value>| v.and_then(Value::as_i64).unwrap_or(0);
    ServerStatus {
        address,
        version_name: strip_codes(value.pointer("/version/name").and_then(Value::as_str).unwrap_or("")),
        protocol: int(value.pointer("/version/protocol")),
        players_online: int(players.and_then(|p| p.get("online"))),
        players_max: int(players.and_then(|p| p.get("max"))),
        player_sample: players
            .and_then(|p| p.get("sample"))
            .and_then(Value::as_array)
            .map(|sample| {
                sample
                    .iter()
                    .filter_map(|p| p.get("name").and_then(Value::as_str))
                    .map(strip_codes)
                    .filter(|n| !n.trim().is_empty())
                    .take(12)
                    .collect()
            })
            .unwrap_or_default(),
        motd_text: motd_text.trim().to_string(),
        motd,
        favicon: value
            .get("favicon")
            .and_then(Value::as_str)
            .filter(|f| f.starts_with("data:image/png;base64,"))
            .map(|f| f.replace(['\n', '\r'], "")),
        latency_ms,
    }
}

// -------------------------------------------------------------- formatting --

const COLORS: [(&str, char, &str); 16] = [
    ("black", '0', "#000000"),
    ("dark_blue", '1', "#0000aa"),
    ("dark_green", '2', "#00aa00"),
    ("dark_aqua", '3', "#00aaaa"),
    ("dark_red", '4', "#aa0000"),
    ("dark_purple", '5', "#aa00aa"),
    ("gold", '6', "#ffaa00"),
    ("gray", '7', "#aaaaaa"),
    ("dark_gray", '8', "#555555"),
    ("blue", '9', "#5555ff"),
    ("green", 'a', "#55ff55"),
    ("aqua", 'b', "#55ffff"),
    ("red", 'c', "#ff5555"),
    ("light_purple", 'd', "#ff55ff"),
    ("yellow", 'e', "#ffff55"),
    ("white", 'f', "#ffffff"),
];

fn named_color(name: &str) -> Option<String> {
    if name.starts_with('#') && name.len() == 7 && name[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(name.to_ascii_lowercase());
    }
    COLORS.iter().find(|(n, _, _)| *n == name).map(|(_, _, hex)| hex.to_string())
}

pub fn strip_codes(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

/// Turns a chat component (or a legacy `§`-coded string) into styled spans.
pub fn motd_spans(description: &Value) -> Vec<MotdSpan> {
    let mut out = vec![];
    walk(description, &MotdSpan::default(), &mut out);
    // Merge neighbours with the same style.
    let mut merged: Vec<MotdSpan> = vec![];
    for span in out.into_iter().filter(|s| !s.text.is_empty()) {
        match merged.last_mut() {
            Some(last) if MotdSpan { text: String::new(), ..last.clone() } == MotdSpan { text: String::new(), ..span.clone() } => {
                last.text.push_str(&span.text)
            }
            _ => merged.push(span),
        }
    }
    merged
}

fn walk(value: &Value, parent: &MotdSpan, out: &mut Vec<MotdSpan>) {
    match value {
        Value::String(text) => push_legacy(text, parent, out),
        Value::Array(items) => {
            // The first element is the parent of the rest.
            let Some((first, rest)) = items.split_first() else { return };
            let style = component_style(first, parent);
            walk(first, parent, out);
            for item in rest {
                walk(item, &style, out);
            }
        }
        Value::Object(obj) => {
            let style = component_style(value, parent);
            if let Some(text) = obj.get("text").and_then(Value::as_str) {
                push_legacy(text, &style, out);
            } else if let Some(key) = obj.get("translate").and_then(Value::as_str) {
                push_legacy(obj.get("fallback").and_then(Value::as_str).unwrap_or(key), &style, out);
            }
            if let Some(extra) = obj.get("extra").and_then(Value::as_array) {
                for item in extra {
                    walk(item, &style, out);
                }
            }
        }
        Value::Number(n) => push_legacy(&n.to_string(), parent, out),
        Value::Bool(b) => push_legacy(&b.to_string(), parent, out),
        Value::Null => {}
    }
}

fn component_style(value: &Value, parent: &MotdSpan) -> MotdSpan {
    let mut style = MotdSpan { text: String::new(), ..parent.clone() };
    let Some(obj) = value.as_object() else { return style };
    if let Some(color) = obj.get("color").and_then(Value::as_str).and_then(named_color) {
        style.color = Some(color);
    }
    let flag = |key: &str, current: bool| obj.get(key).and_then(Value::as_bool).unwrap_or(current);
    style.bold = flag("bold", style.bold);
    style.italic = flag("italic", style.italic);
    style.underlined = flag("underlined", style.underlined);
    style.strikethrough = flag("strikethrough", style.strikethrough);
    style.obfuscated = flag("obfuscated", style.obfuscated);
    style
}

/// Applies `§` codes inside a text run, starting from `base`.
fn push_legacy(text: &str, base: &MotdSpan, out: &mut Vec<MotdSpan>) {
    let mut current = MotdSpan { text: String::new(), ..base.clone() };
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '§' {
            current.text.push(c);
            continue;
        }
        let Some(code) = chars.next().map(|c| c.to_ascii_lowercase()) else { break };
        let next = std::mem::take(&mut current.text);
        if !next.is_empty() {
            out.push(MotdSpan { text: next, ..current.clone() });
        }
        if let Some((_, _, hex)) = COLORS.iter().find(|(_, k, _)| *k == code) {
            // A colour code resets formatting, as in the game.
            current = MotdSpan { color: Some(hex.to_string()), ..MotdSpan::default() };
        } else {
            match code {
                'l' => current.bold = true,
                'o' => current.italic = true,
                'n' => current.underlined = true,
                'm' => current.strikethrough = true,
                'k' => current.obfuscated = true,
                'r' => current = MotdSpan { text: String::new(), ..base.clone() },
                _ => {}
            }
        }
    }
    if !current.text.is_empty() {
        out.push(current);
    }
}

// ---------------------------------------------------------------- protocol --

fn write_varint(buf: &mut Vec<u8>, value: i32) {
    let mut value = value as u32;
    loop {
        if value & !0x7f == 0 {
            buf.push(value as u8);
            return;
        }
        buf.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
}

fn write_string(buf: &mut Vec<u8>, text: &str) {
    write_varint(buf, text.len() as i32);
    buf.extend_from_slice(text.as_bytes());
}

fn framed(payload: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    write_varint(&mut out, payload.len() as i32);
    out.extend_from_slice(payload);
    out
}

fn read_varint(cursor: &mut &[u8]) -> Result<i32> {
    let mut value: u32 = 0;
    for i in 0..5 {
        let (&byte, rest) = cursor.split_first().ok_or_else(|| anyhow!("伺服器回應不完整"))?;
        *cursor = rest;
        value |= ((byte & 0x7f) as u32) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    bail!("伺服器回應格式不正確")
}

fn read_string(cursor: &mut &[u8]) -> Result<String> {
    let len = read_varint(cursor)?;
    let len = usize::try_from(len).map_err(|_| anyhow!("伺服器回應格式不正確"))?;
    if len > cursor.len() {
        bail!("伺服器回應不完整");
    }
    let (text, rest) = cursor.split_at(len);
    *cursor = rest;
    Ok(String::from_utf8_lossy(text).into_owned())
}

async fn read_stream_varint(stream: &mut TcpStream) -> Result<i32> {
    let mut value: u32 = 0;
    for i in 0..5 {
        let byte = stream.read_u8().await.map_err(|_| anyhow!("伺服器中斷了連線，可能不是 Minecraft 伺服器"))?;
        value |= ((byte & 0x7f) as u32) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    bail!("伺服器回應格式不正確")
}

async fn read_packet(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let len = read_stream_varint(stream).await?;
    let len = usize::try_from(len).ok().filter(|l| *l > 0 && *l <= MAX_PACKET).ok_or_else(|| anyhow!("伺服器回應格式不正確"))?;
    let mut buf = vec![0; len];
    stream.read_exact(&mut buf).await.map_err(|_| anyhow!("伺服器回應不完整"))?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_addresses() {
        assert_eq!(parse_address(" Play.Example.com ").unwrap(), ("play.example.com".into(), None));
        assert_eq!(parse_address("mc.example.com:25566").unwrap(), ("mc.example.com".into(), Some(25566)));
        assert_eq!(parse_address("127.0.0.1:1").unwrap(), ("127.0.0.1".into(), Some(1)));
        assert_eq!(parse_address("[::1]:25570").unwrap(), ("::1".into(), Some(25570)));
        assert_eq!(parse_address("::1").unwrap(), ("::1".into(), None));
        assert_eq!(parse_address("localhost").unwrap(), ("localhost".into(), None));
        for bad in ["", "a b", "host:0", "host:70000", "host:", "[::1", "bad_host!", "a..b"] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
        assert_eq!(format_address("::1", Some(25565)), "[::1]:25565");
        let binding = ServerBinding { address: " MC.Example.com:25565 ".into(), auto_join: true };
        assert_eq!(binding.normalized().unwrap().address, "mc.example.com:25565");
    }

    #[tokio::test]
    async fn join_arguments_by_version() {
        let binding = ServerBinding { address: "127.0.0.1".into(), auto_join: true };
        assert_eq!(join_arguments(&binding, true).await.unwrap(), vec!["--quickPlayMultiplayer", "127.0.0.1"]);
        assert_eq!(join_arguments(&binding, false).await.unwrap(), vec!["--server", "127.0.0.1", "--port", "25565"]);
        let binding = ServerBinding { address: "[::1]:25570".into(), auto_join: true };
        assert_eq!(join_arguments(&binding, true).await.unwrap(), vec!["--quickPlayMultiplayer", "[::1]:25570"]);
    }

    #[test]
    fn varints_round_trip() {
        for value in [0, 1, 127, 128, 255, 25565, 2_097_151, -1, i32::MAX] {
            let mut buf = vec![];
            write_varint(&mut buf, value);
            let mut cursor = buf.as_slice();
            assert_eq!(read_varint(&mut cursor).unwrap(), value);
            assert!(cursor.is_empty());
        }
        let mut buf = vec![];
        write_varint(&mut buf, -1);
        assert_eq!(buf, [0xff, 0xff, 0xff, 0xff, 0x0f]);
    }

    #[test]
    fn legacy_motd() {
        let spans = motd_spans(&json!("§aHello §c§lWorld§r!"));
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0], MotdSpan { text: "Hello ".into(), color: Some("#55ff55".into()), ..Default::default() });
        assert_eq!(spans[1], MotdSpan { text: "World".into(), color: Some("#ff5555".into()), bold: true, ..Default::default() });
        assert_eq!(spans[2].text, "!");
        assert_eq!(spans[2].color, None);
    }

    #[test]
    fn component_motd() {
        let value = json!({
            "text": "",
            "extra": [
                {"text": "Hyper", "color": "gold", "bold": true},
                {"text": "Server ", "color": "#12AB34", "extra": [{"text": "1.21", "italic": true}]},
                "\n§7second line"
            ]
        });
        let spans = motd_spans(&value);
        assert_eq!(spans[0], MotdSpan { text: "Hyper".into(), color: Some("#ffaa00".into()), bold: true, ..Default::default() });
        assert_eq!(spans[1], MotdSpan { text: "Server ".into(), color: Some("#12ab34".into()), ..Default::default() });
        assert_eq!(spans[2], MotdSpan { text: "1.21".into(), color: Some("#12ab34".into()), italic: true, ..Default::default() });
        assert_eq!(spans[3].text, "\n");
        assert_eq!(spans[4], MotdSpan { text: "second line".into(), color: Some("#aaaaaa".into()), ..Default::default() });
    }

    #[test]
    fn parses_status() {
        let status = parse_status(
            &json!({
                "version": {"name": "§cPaper 1.21.4", "protocol": 769},
                "players": {"max": 100, "online": 7, "sample": [{"name": "§6Alex", "id": "x"}, {"name": "", "id": "y"}]},
                "description": "A Minecraft Server",
                "favicon": "data:image/png;base64,iVBOR\nw0K"
            }),
            "localhost".into(),
            12,
        );
        assert_eq!(status.version_name, "Paper 1.21.4");
        assert_eq!((status.players_online, status.players_max, status.protocol), (7, 100, 769));
        assert_eq!(status.player_sample, vec!["Alex"]);
        assert_eq!(status.motd_text, "A Minecraft Server");
        assert_eq!(status.favicon.as_deref(), Some("data:image/png;base64,iVBORw0K"));
    }

    /// A fake server answering a status request and a ping.
    #[tokio::test]
    async fn pings_a_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let handshake = read_packet(&mut socket).await.unwrap();
            let mut cursor = handshake.as_slice();
            assert_eq!(read_varint(&mut cursor).unwrap(), 0);
            assert_eq!(read_varint(&mut cursor).unwrap(), -1);
            assert_eq!(read_string(&mut cursor).unwrap(), "127.0.0.1");
            assert_eq!(read_packet(&mut socket).await.unwrap(), vec![0]);
            let mut response = vec![];
            write_varint(&mut response, 0);
            write_string(
                &mut response,
                r#"{"version":{"name":"1.21.4","protocol":769},"players":{"max":20,"online":3},"description":{"text":"Hi"}}"#,
            );
            socket.write_all(&framed(&response)).await.unwrap();
            let ping = read_packet(&mut socket).await.unwrap();
            socket.write_all(&framed(&ping)).await.unwrap();
        });
        let status = ping(&format!("127.0.0.1:{port}")).await.unwrap();
        assert_eq!(status.players_online, 3);
        assert_eq!(status.motd_text, "Hi");
        assert_eq!(status.address, format!("127.0.0.1:{port}"));
    }

    /// `SERVER_ADDR=play.example.com cargo test -p idea-core live_ping -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_ping() {
        let address = std::env::var("SERVER_ADDR").expect("SERVER_ADDR");
        let status = ping(&address).await.unwrap();
        println!("{status:#?}");
        println!("join (old): {:?}", join_arguments(&ServerBinding { address, auto_join: true }, false).await.unwrap());
    }

    #[tokio::test]
    async fn closed_port_fails() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(ping(&format!("127.0.0.1:{port}")).await.is_err());
    }
}
