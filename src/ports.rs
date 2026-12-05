//! Port discovery from /proc: which TCP ports are listening and which process owns them.

use std::{
    collections::HashMap,
    fs,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
};

#[derive(Clone, Debug)]
pub struct ListenSocket {
    pub port: u16,
    pub addr: String,
    pub pid: Option<u32>,
    pub process: Option<String>,
}

fn parse_v4(hex: &str) -> Option<String> {
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(Ipv4Addr::from(n.to_le_bytes()).to_string())
}

fn parse_v6(hex: &str) -> Option<String> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for word in 0..4 {
        let w = u32::from_str_radix(&hex[word * 8..word * 8 + 8], 16).ok()?;
        bytes[word * 4..word * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    let ip = Ipv6Addr::from(bytes);
    Some(match ip.to_ipv4_mapped() {
        Some(v4) => v4.to_string(),
        None => ip.to_string(),
    })
}

/// Parses a /proc/net/tcp{,6} table into (addr, port, inode) for LISTEN sockets.
fn parse_table(text: &str, v6: bool) -> Vec<(String, u16, u64)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || f[3] != "0A" {
                return None;
            }
            let (addr_hex, port_hex) = f[1].split_once(':')?;
            let addr = if v6 { parse_v6(addr_hex)? } else { parse_v4(addr_hex)? };
            let port = u16::from_str_radix(port_hex, 16).ok()?;
            let inode = f[9].parse().ok()?;
            Some((addr, port, inode))
        })
        .collect()
}

/// Maps socket inodes to (pid, comm) by scanning /proc/*/fd. Only readable processes resolve.
fn socket_owners() -> HashMap<u64, (u32, String)> {
    let mut map = HashMap::new();
    let Ok(procs) = fs::read_dir("/proc") else {
        return map;
    };
    for entry in procs.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        let mut comm: Option<String> = None;
        for fd in fds.flatten() {
            let Ok(target) = fs::read_link(fd.path()) else {
                continue;
            };
            let Some(inode) = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:["))
                .and_then(|t| t.strip_suffix(']'))
                .and_then(|t| t.parse::<u64>().ok())
            else {
                continue;
            };
            let name = comm
                .get_or_insert_with(|| process_name(pid).unwrap_or_default())
                .clone();
            map.insert(inode, (pid, name));
        }
    }
    map
}

pub fn process_name(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
}

pub fn listening_sockets() -> Vec<ListenSocket> {
    let mut raw = Vec::new();
    if let Ok(t) = fs::read_to_string("/proc/net/tcp") {
        raw.extend(parse_table(&t, false));
    }
    if let Ok(t) = fs::read_to_string("/proc/net/tcp6") {
        raw.extend(parse_table(&t, true));
    }
    let owners = socket_owners();
    let mut out: Vec<ListenSocket> = raw
        .into_iter()
        .map(|(addr, port, inode)| {
            let owner = owners.get(&inode);
            ListenSocket {
                port,
                addr,
                pid: owner.map(|o| o.0),
                process: owner.map(|o| o.1.clone()),
            }
        })
        .collect();
    out.sort_by(|a, b| a.port.cmp(&b.port).then(a.addr.cmp(&b.addr)));
    out.dedup_by(|a, b| a.port == b.port && a.addr == b.addr);
    out
}

/// Who listens on `port` (any address), if anyone.
pub fn port_owner(port: u16) -> Option<ListenSocket> {
    listening_sockets().into_iter().find(|s| s.port == port)
}

pub fn is_port_free(host: &str, port: u16) -> bool {
    let host = match host.trim() {
        "" => "127.0.0.1",
        h => h,
    };
    let addr = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    TcpListener::bind(addr).is_ok() && !listening_sockets().iter().any(|s| s.port == port)
}

pub fn find_free_port(start: u16, end: u16, exclude: &[u16]) -> Option<u16> {
    let listening: Vec<u16> = listening_sockets().iter().map(|s| s.port).collect();
    (start..=end.max(start)).find(|p| {
        !exclude.contains(p)
            && !listening.contains(p)
            && TcpListener::bind(("127.0.0.1", *p)).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_tables() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0000000000000000 100 0 0 10 0\n   1: 0100007F:1F91 0100007F:9999 01 00000000:00000000 00:00000000 00000000  1000        0 999 1";
        let rows = parse_table(v4, false);
        assert_eq!(rows, vec![("127.0.0.1".to_string(), 8080, 12345)]);

        let v6 = "header\n   0: 00000000000000000000000001000000:22B8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 777 1";
        let rows = parse_table(v6, true);
        assert_eq!(rows, vec![("::1".to_string(), 8888, 777)]);
    }

    #[test]
    fn finds_a_free_port_and_detects_busy() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = l.local_addr().unwrap().port();
        assert!(!is_port_free("127.0.0.1", busy));
        let owner = port_owner(busy).expect("own listener visible");
        assert_eq!(owner.pid, Some(std::process::id()));
        let free = find_free_port(busy, busy.saturating_add(50), &[]).unwrap();
        assert_ne!(free, busy);
    }
}
