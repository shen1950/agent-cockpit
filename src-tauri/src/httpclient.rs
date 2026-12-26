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

/// 198.18.0.0/15 是 fake-ip 段（mihomo/clash 等 TUN 模式给被代理域名分配的假地址）。
///
/// 2026-12-22 实测：sub.omniai.cc 解析出 198.18.1.85（v4）和两条真实 v6。
/// 打 v4 fake-ip 稳定落 Cloudflare PDX 边缘 → `/api/checkin/status` 回
/// 403 region_unavailable（6/6 全 403）；打真实 v6 稳定 SEA → 6/6 全 200。
/// 同一把令牌、同一个接口，差别只在出口地址族。
///
/// 所以 `ipv4_resolver` 的「v4 排前面」在有 fake-ip 的机器上会**主动挑错那条路**。
/// 这不是「IPv4 不通」而是「IPv4 是假地址」，所以不能简单丢掉 v4（别的机器要靠它），
/// 而是：fake-ip 段降到最后，把真实地址排在前面；v4/v6 都保留。
pub fn is_fake_ip(addr: &SocketAddr) -> bool {
    match addr.ip() {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 198 && (o[1] == 18 || o[1] == 19)
        }
        _ => false,
    }
}

fn sort_addrs(addresses: &mut [SocketAddr]) {
    // 排序键（两级）：① fake-ip 段排最后；② 其余仍按「v4 在前、v6 在后」。
    //
    // ② 不能省：原来的 `sort_by_key(SocketAddr::is_ipv6)` 就是为了让 v4 先连
    // （本机无 IPv6 路由时 v6 会白等一个连接超时）。只按 fake-ip 排会把真实 v6
    // 顶到真实 v4 前面，给别的机器/别的站点引入几秒的连接等待。
    addresses.sort_by_key(|a| (is_fake_ip(a), a.is_ipv6()));
}

fn ipv4_resolver(netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
    let mut addresses: Vec<_> = netloc.to_socket_addrs()?.collect();
    sort_addrs(&mut addresses);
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
        // ⚠ **别跟着环境变量里的 HTTP(S)_PROXY 走**：本机环境代理 127.0.0.1:9784
        // 是 TUN 模式之外的另一条出口，会把请求甩到被站点区域限制的 Cloudflare 边缘。
        // ureq 的 AgentBuilder 默认 try_proxy_from_env=true，不显式关掉就会踩。
        // 和 agentfind/companion 同口径。
        .try_proxy_from_env(false)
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

    /// **fake-ip 段必须排到最后**（2026-12-22）。
    ///
    /// 本机 mihomo TUN 把 sub.omniai.cc 解析成 198.18.1.85（假地址），
    /// 走它会落到被站点区域限制的 Cloudflare PDX 边缘回 403；
    /// 走真实 IPv6 落 SEA 正常 200。解析器把假地址排前面 = 主动挑那条坏路。
    #[test]
    fn fake_ip_addresses_are_sorted_last() {
        use std::net::Ipv4Addr;
        let fake: SocketAddr = format!("{}:443", Ipv4Addr::new(198, 18, 1, 85)).parse().unwrap();
        let fake2: SocketAddr = format!("{}:443", Ipv4Addr::new(198, 19, 0, 7)).parse().unwrap();
        let real: SocketAddr = "1.2.3.4:443".parse().unwrap();
        let v6: SocketAddr = "[2606:4700:3037::ac43:bf56]:443".parse().unwrap();
        assert!(is_fake_ip(&fake));
        assert!(is_fake_ip(&fake2));
        assert!(!is_fake_ip(&real));
        assert!(!is_fake_ip(&v6));
        let mut addrs = vec![fake, v6, fake2, real];
        sort_addrs(&mut addrs);
        assert_eq!(addrs.len(), 4);
        assert_eq!(addrs[0], real, "真实 v4 排第一");
        assert_eq!(addrs[1], v6, "真实 v6 排第二");
        assert_eq!(addrs[2], fake, "fake-ip 排到后面");
        assert_eq!(addrs[3], fake2, "fake-ip 保持原有相对顺序");
    }

    /// 只有真实地址时顺序不能变：v4 仍要排在 v6 前面。
    /// 否则本机无 IPv6 路由的机器会先白等一个 v6 连接超时。
    #[test]
    fn real_addresses_keep_v4_first() {
        let v6: SocketAddr = "[2606:4700:3037::ac43:bf56]:443".parse().unwrap();
        let real: SocketAddr = "1.2.3.4:443".parse().unwrap();
        let mut addrs = vec![v6, real];
        sort_addrs(&mut addrs);
        assert_eq!(addrs[0], real);
        assert_eq!(addrs[1], v6);
    }

    /// 只有 fake-ip 时也不能把地址清空——别的机器上 v4 是唯一可用路径。
    #[test]
    fn fake_ip_only_still_returns_addresses() {
        use std::net::Ipv4Addr;
        let fake: SocketAddr = format!("{}:443", Ipv4Addr::new(198, 18, 1, 85)).parse().unwrap();
        let mut addrs = vec![fake];
        sort_addrs(&mut addrs);
        assert_eq!(addrs.len(), 1);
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
