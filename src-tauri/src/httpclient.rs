//! 统一的 HTTP 客户端构造。
//!
//! ureq 2.x 的 `timeout_connect` 默认 30 秒，而且**优先于** `timeout()`——
//! `ureq::get(url).timeout(8s)` 里那个 8 秒管不着连接阶段；DNS 解析更是
//! 完全没有 deadline（ureq 源码里写着 "TODO: Find a way to apply deadline to
//! DNS lookup"）。本机没有 IPv6 路由，目标域名又同时给出 A/AAAA 记录时，
//! 客户端会先卡在不通的 IPv6 上，一个本该 0.1 秒的请求能拖到 22~45 秒。
//!
//! 这不是个别调用点的问题：项目里二十多处 ureq 调用散着写，构造方式各不相同，
//! 谁漏了都可能被同一条 IPv6 死路咬到。所以连接参数和解析策略统一收在这里，
//! 调用点只管传超时。

use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;

/// TCP 连接的预算，系统解析器本身没有 DNS deadline。
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

fn ipv4_resolver(netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
    let mut addresses: Vec<_> = netloc.to_socket_addrs()?.collect();
    addresses.sort_by_key(SocketAddr::is_ipv6);
    Ok(addresses)
}

/// 供个别自带代理逻辑的调用点（如 antigravity）复用：IPv4 优先的解析器。
/// IPv6 地址排后面但不丢弃（[::1] 这类字面量回环仍可用）。
pub fn resolve_ipv4_first(netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
    ipv4_resolver(netloc)
}

pub fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .timeout_connect(CONNECT_TIMEOUT.min(timeout))
        .resolver(ipv4_resolver)
        .build()
}

/// 默认 agent：给「顺手探一下、失败也无所谓」的轻量请求用。
pub fn default_agent() -> ureq::Agent {
    agent(Duration::from_secs(30))
}

/// 一次性请求：等效于 `agent(timeout).get(url)`，但不必调用方自己建 agent。
pub fn get(url: &str, timeout: Duration) -> ureq::Request {
    agent(timeout).get(url)
}

pub fn post(url: &str, timeout: Duration) -> ureq::Request {
    agent(timeout).post(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_ipv6_literal_and_port() {
        assert_eq!(ipv4_resolver("[::1]:8181").unwrap(), vec!["[::1]:8181".parse::<SocketAddr>().unwrap()]);
    }

    #[test]
    fn get_and_post_reach_the_requested_port() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/probe", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for method in ["GET", "POST"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                let mut reader = BufReader::new(&stream);
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("{method} /probe ")));
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() { break; }
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        let timeout = Duration::from_secs(2);
        assert_eq!(get(&url, timeout).call().unwrap().status(), 200);
        assert_eq!(post(&url, timeout).send_bytes(&[]).unwrap().status(), 200);
        server.join().unwrap();
    }
}
