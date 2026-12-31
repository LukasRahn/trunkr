//! Who has a port of this computer: the program that listens there, and which of our shells it was
//! started in. Read from the system's own table, so nobody is asked and no connection is made.
//! macOS has no such table to read without more: [`look`] says so.

use std::time::Instant;

/// A program that listens on a port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Server {
    pub port: u16,
    /// Its process, where this user may see it.
    pub pid: Option<u32>,
    /// The shell it was started in, of those asked about; `None`: it is no program of theirs.
    pub shell: Option<u32>,
}

/// What a [`look`] saw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub servers: Vec<Server>,
    /// The shells asked about that run a program.
    pub busy: Vec<u32>,
}

/// Who listens on one of `ports`, and in which of the shells with the process ids `shells`. `None`
/// where the system does not tell.
pub fn look(ports: &[u16], shells: &[u32]) -> Option<Seen> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        let list = crate::peer::list_since(Instant::now())?;
        let shell_of = |pid: u32| crate::peer::among(pid, shells, &list);
        let found = sys::listeners(ports, &|| {
            list.iter().map(|p| p.pid).filter(|pid| shell_of(*pid).is_some()).collect()
        })?;
        let mut servers: Vec<Server> = Vec::new();
        for (port, pid) in found {
            let shell = pid.and_then(shell_of);
            // On both families, or through a helper beside it: one of ours says most.
            match servers.iter_mut().find(|known| known.port == port) {
                Some(known) if known.shell.is_none() => *known = Server { port, pid, shell },
                Some(_) => {}
                None => servers.push(Server { port, pid, shell }),
            }
        }
        let busy = shells.iter().copied().filter(|&shell| crate::peer::has_child(shell, &list));
        Some(Seen { servers, busy: busy.collect() })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (ports, shells, Instant::now);
        None
    }
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    /// The table of the listening ports of `family`, as 32-bit words: how many rows, then those.
    fn table(family: u16) -> Option<Vec<u32>> {
        let mut words = vec![0u32; 4096];
        // It can grow while it is asked for.
        for _ in 0..5 {
            let mut size = u32::try_from(words.len() * 4).ok()?;
            // SAFETY: `words` holds `size` writable bytes, aligned as the table's rows are.
            let said = unsafe {
                GetExtendedTcpTable(
                    words.as_mut_ptr().cast(),
                    &mut size,
                    0,
                    family.into(),
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            match said {
                NO_ERROR => return Some(words),
                ERROR_INSUFFICIENT_BUFFER => words.resize(size as usize / 4 + 1024, 0),
                _ => return None,
            }
        }
        None
    }

    pub fn listeners(ports: &[u16], _: &dyn Fn() -> Vec<u32>) -> Option<Vec<(u16, Option<u32>)>> {
        // Where a row has its port and its process, in words.
        const ROW: usize = std::mem::size_of::<MIB_TCPROW_OWNER_PID>() / 4;
        const ROW6: usize = std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>() / 4;
        let mut found = Vec::new();
        for (family, row, port, pid) in [(AF_INET, ROW, 2, 5), (AF_INET6, ROW6, 5, 13)] {
            // One family can be switched off.
            let Some(words) = table(family) else { continue };
            let (count, rows) = words.split_first()?;
            for row in rows.chunks_exact(row).take(*count as usize) {
                let number = u16::from_be(row[port] as u16);
                if ports.contains(&number) {
                    found.push((number, Some(row[pid])));
                }
            }
        }
        Some(found)
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::collections::HashMap;

    /// `ours`: the processes started in our shells, the only ones whose open files are looked at.
    pub fn listeners(
        ports: &[u16],
        ours: &dyn Fn() -> Vec<u32>,
    ) -> Option<Vec<(u16, Option<u32>)>> {
        let tables = ["/proc/net/tcp", "/proc/net/tcp6"];
        let tables = tables.iter().filter_map(|table| std::fs::read_to_string(table).ok());
        let found: Vec<(u16, u64)> = tables
            .flat_map(|table| super::listening(&table))
            .filter(|(port, _)| ports.contains(port))
            .collect();
        if found.is_empty() {
            return Some(Vec::new());
        }
        let mut holds: HashMap<u64, u32> = HashMap::new();
        for pid in ours() {
            let Ok(open) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { continue };
            for link in open.flatten().filter_map(|file| std::fs::read_link(file.path()).ok()) {
                let socket = link.to_str().and_then(|link| link.strip_prefix("socket:["));
                let inode = socket.and_then(|inode| inode.strip_suffix(']')?.parse().ok());
                if let Some(inode) = inode {
                    holds.entry(inode).or_insert(pid);
                }
            }
        }
        Some(found.into_iter().map(|(port, inode)| (port, holds.get(&inode).copied())).collect())
    }
}

/// The ports of a `/proc/net/tcp` that somebody listens on, each with its socket's inode.
#[cfg(any(target_os = "linux", test))]
fn listening(table: &str) -> impl Iterator<Item = (u16, u64)> {
    table.lines().skip(1).filter_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let port = fields.next()?.rsplit_once(':')?.1;
        let listens = fields.nth(1)? == "0A";
        let inode = fields.nth(5)?.parse().ok()?;
        listens.then_some((u16::from_str_radix(port, 16).ok()?, inode))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_names_who_listens() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41211 1 0 100 0 0 10 0\n   1: 0100007F:1435 0100007F:C0DE 01 00000000:00000000 00:00000000 00000000  1000        0 41300 1 0 20 4 30 10 -1\n";
        assert_eq!(listening(table).collect::<Vec<_>>(), [(5173, 41211)]);
    }

    /// WHEN a program of one of the shells listens on a port THEN that shell has it; one that no shell
    /// started is outside, and once nobody listens there is none.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_port_is_its_shells() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let own = std::process::id();
        let ours = Server { port, pid: Some(own), shell: Some(own) };
        assert_eq!(look(&[port], &[own]).unwrap().servers, [ours]);
        let outside = look(&[port], &[u32::MAX]).unwrap().servers;
        assert_eq!(outside.iter().map(|s| (s.port, s.shell)).collect::<Vec<_>>(), [(port, None)]);
        #[cfg(windows)]
        assert!(crate::peer::program(own).is_some_and(|name| name.starts_with("trunkr_askpass")));
        drop(server);
        assert_eq!(look(&[port], &[own]).unwrap().servers, []);
    }
}
