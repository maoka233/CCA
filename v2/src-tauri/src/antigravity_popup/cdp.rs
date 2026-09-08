//! Small loopback-only CDP WebSocket transport. No proxy, cookies, credentials or TLS bypass.
//! RFC 6455 handshake, client masking, continuation and ping/pong handling.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};
const LIMIT: usize = 2 * 1024 * 1024;
fn io(e: std::io::Error) -> String {
    format!("本机调试连接失败：{}", e.kind())
}
pub(super) fn checked_url(text: &str, port: u16) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(text).map_err(|_| "调试地址无效")?;
    if port == 0
        || url.scheme() != "ws"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        || url.port() != Some(port)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || !url.path().starts_with("/devtools/")
    {
        return Err("仅允许 Antigravity 本机调试端口。".into());
    }
    Ok(url)
}
// SHA-1 is required by the WebSocket handshake only. It is not used for credential storage,
// signatures, or application integrity. The known RFC handshake vector is covered by tests.
fn sha1(input: &[u8]) -> [u8; 20] {
    let mut bytes = input.to_vec();
    let bits = (bytes.len() as u64) * 8;
    bytes.push(0x80);
    while bytes.len() % 64 != 56 {
        bytes.push(0);
    }
    bytes.extend_from_slice(&bits.to_be_bytes());
    let mut state = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for chunk in bytes.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, b) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes(b.try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (slot, word) in state.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(word);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
fn accept(key: &str) -> String {
    STANDARD.encode(sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ))
}
fn frame(opcode: u8, bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() > LIMIT {
        return Err("调试消息过大。".into());
    }
    let mut out = vec![0x80 | opcode];
    match bytes.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n <= u16::MAX as usize => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    let id = uuid::Uuid::new_v4();
    let mask = &id.as_bytes()[..4];
    out.extend_from_slice(mask);
    out.extend(bytes.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    Ok(out)
}
fn read_frame(reader: &mut impl Read) -> Result<(bool, u8, Vec<u8>), String> {
    let mut head = [0u8; 2];
    reader.read_exact(&mut head).map_err(io)?;
    if head[0] & 0x70 != 0 || head[1] & 0x80 != 0 {
        return Err("调试 WebSocket 帧格式不支持。".into());
    }
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 15;
    let mut len = (head[1] & 127) as u64;
    if len == 126 {
        let mut b = [0; 2];
        reader.read_exact(&mut b).map_err(io)?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0; 8];
        reader.read_exact(&mut b).map_err(io)?;
        len = u64::from_be_bytes(b);
    }
    if len > LIMIT as u64 || opcode >= 8 && (!fin || len > 125) {
        return Err("调试 WebSocket 帧超过限制。".into());
    }
    let mut body = vec![0; len as usize];
    reader.read_exact(&mut body).map_err(io)?;
    Ok((fin, opcode, body))
}
fn upgrade(url: &reqwest::Url, port: u16) -> Result<BufReader<TcpStream>, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).map_err(io)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(1800)))
        .map_err(io)?;
    stream
        .set_write_timeout(Some(Duration::from_millis(1800)))
        .map_err(io)?;
    let nonce = STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
    let request=format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {nonce}\r\nSec-WebSocket-Version: 13\r\n\r\n",url.path());
    stream.write_all(request.as_bytes()).map_err(io)?;
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader
        .by_ref()
        .take(1024)
        .read_line(&mut first)
        .map_err(io)?;
    if first.split_whitespace().nth(1) != Some("101") {
        return Err("本机调试端口拒绝 WebSocket 握手。".into());
    }
    let mut upgrade = false;
    let mut connection = false;
    let mut accept_ok = false;
    let mut total = first.len();
    loop {
        let mut line = String::new();
        reader
            .by_ref()
            .take(65537 - total as u64)
            .read_line(&mut line)
            .map_err(io)?;
        total += line.len();
        if line.is_empty() || total > 65536 {
            return Err("调试握手头无效。".into());
        }
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').ok_or("调试握手头无效")?;
        let value = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
            "connection" => {
                connection = value
                    .split(',')
                    .any(|s| s.trim().eq_ignore_ascii_case("upgrade"))
            }
            "sec-websocket-accept" => accept_ok = value == accept(&nonce),
            "sec-websocket-extensions" | "sec-websocket-protocol" => {
                return Err("调试握手返回了未请求的扩展。".into())
            }
            _ => {}
        }
    }
    if !upgrade || !connection || !accept_ok {
        return Err("调试 WebSocket 握手校验失败。".into());
    }
    Ok(reader)
}
pub(super) fn evaluate(text: &str, port: u16, expression: &str) -> Result<String, String> {
    let url = checked_url(text, port)?;
    let mut socket = upgrade(&url, port)?;
    let request = json!({"id":1,"method":"Runtime.evaluate","params":{"expression":expression,"silent":true,"returnByValue":true,"includeCommandLineAPI":false}});
    socket
        .get_mut()
        .write_all(&frame(1, &serde_json::to_vec(&request).unwrap())?)
        .map_err(io)?;
    let until = Instant::now() + Duration::from_secs(2);
    let mut fragment = vec![];
    let mut fragmented = false;
    loop {
        if Instant::now() >= until {
            return Err("调试脚本确认超时。".into());
        }
        socket
            .get_mut()
            .set_read_timeout(Some(
                until
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))
            .map_err(io)?;
        let (fin, opcode, body) = read_frame(&mut socket)?;
        match opcode {
            8 => return Err("调试连接在脚本确认前关闭。".into()),
            9 => {
                socket.get_mut().write_all(&frame(10, &body)?).map_err(io)?;
                continue;
            }
            10 => continue,
            1 => {
                if fragmented {
                    return Err("调试消息分片顺序无效。".into());
                }
                fragment = body;
                fragmented = !fin;
            }
            0 => {
                if !fragmented {
                    return Err("调试消息缺少首帧。".into());
                }
                if fragment.len() + body.len() > LIMIT {
                    return Err("调试消息超过限制。".into());
                }
                fragment.extend(body);
                fragmented = !fin;
            }
            _ => return Err("调试连接返回非文本消息。".into()),
        }
        if !fin {
            continue;
        }
        let message: Value =
            serde_json::from_slice(&fragment).map_err(|_| "调试消息不是有效 JSON")?;
        fragment.clear();
        if message["id"].as_u64() != Some(1) {
            continue;
        }
        if message.get("error").is_some() || message["result"].get("exceptionDetails").is_some() {
            return Err("客户端拒绝执行重试脚本。".into());
        }
        let value = message["result"]["result"]["value"]
            .as_str()
            .ok_or("客户端未返回脚本状态")?
            .to_owned();
        let _ = socket
            .get_mut()
            .write_all(&frame(8, &1000u16.to_be_bytes())?);
        return Ok(value);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handshake_matches_rfc6455_vector() {
        assert_eq!(
            accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(
            sha1(b"abc")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }
    #[test]
    fn frames_are_masked_and_roundtrip_all_length_forms() {
        for n in [0, 8, 125, 126, 4096, 65536] {
            let data = vec![b'x'; n];
            let bytes = frame(1, &data).unwrap();
            assert_eq!(bytes[0], 129);
            assert_ne!(bytes[1] & 128, 0);
            let offset = if n < 126 {
                2
            } else if n <= 65535 {
                4
            } else {
                10
            };
            let mask = &bytes[offset..offset + 4];
            let plain: Vec<_> = bytes[offset + 4..]
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ mask[i % 4])
                .collect();
            assert_eq!(plain, data);
        }
    }
    #[test]
    fn malformed_control_masked_and_oversized_frames_are_rejected() {
        for bytes in [
            vec![0x09, 0],
            vec![0x81, 0x80],
            vec![0x89, 126, 0, 126],
            vec![0x81, 127, 0x80, 0, 0, 0, 0, 0, 0, 0],
        ] {
            assert!(read_frame(&mut bytes.as_slice()).is_err());
        }
    }
    #[test]
    fn only_exact_loopback_port_can_receive_the_script() {
        assert!(checked_url("ws://localhost:1234/devtools/page/a", 1234).is_ok());
        for url in [
            "ws://example.com:1234/devtools/page/a",
            "ws://127.0.0.1:9999/devtools/page/a",
            "ws://user@127.0.0.1:1234/devtools/page/a",
            "wss://127.0.0.1:1234/devtools/page/a",
            "ws://127.0.0.1:1234/other",
            "ws://127.0.0.1:1234/devtools/page/a?key=x",
        ] {
            assert!(checked_url(url, 1234).is_err());
        }
    }
    #[test]
    fn reads_server_text_continuation_and_ping_frames() {
        assert_eq!(
            read_frame(&mut [0x01, 2, b'a', b'b'].as_slice()).unwrap(),
            (false, 1, b"ab".to_vec())
        );
        assert_eq!(
            read_frame(&mut [0x80, 1, b'c'].as_slice()).unwrap(),
            (true, 0, b"c".to_vec())
        );
        assert_eq!(
            read_frame(&mut [0x89, 1, b'p'].as_slice()).unwrap(),
            (true, 9, b"p".to_vec())
        );
    }
    #[test]
    fn real_loopback_handshake_retains_coalesced_frames_and_confirms_execution() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut r = BufReader::new(s);
            let mut nonce = String::new();
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if line.to_ascii_lowercase().starts_with("sec-websocket-key:") {
                    nonce = line.split_once(':').unwrap().1.trim().into();
                }
            }
            let response=format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",accept(&nonce));
            let mut packet = response.into_bytes();
            let body =
                serde_json::to_vec(&json!({"id":1,"result":{"result":{"value":"installed"}}}))
                    .unwrap();
            packet.extend([0x81, body.len() as u8]);
            packet.extend(body);
            r.get_mut().write_all(&packet).unwrap();
            let mut two = [0; 2];
            r.read_exact(&mut two).unwrap();
            assert_eq!(two[0], 0x81);
            assert_ne!(two[1] & 128, 0);
        });
        assert_eq!(
            evaluate(
                &format!("ws://127.0.0.1:{port}/devtools/page/fixture"),
                port,
                "'fixture'"
            )
            .unwrap(),
            "installed"
        );
        handle.join().unwrap();
    }
}
