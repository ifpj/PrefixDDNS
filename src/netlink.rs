use crate::webhook::prefix;
use anyhow::Result;
use futures::{FutureExt, TryStreamExt};
use netlink_packet_route::{
    address::{AddressAttribute, AddressHeaderFlag, AddressMessage},
    link::LinkAttribute,
    AddressFamily,
};
use netlink_sys::{AsyncSocket, AsyncSocketExt, SocketAddr, TokioSocket};
use rtnetlink::constants::{RTMGRP_IPV6_IFADDR, RTMGRP_LINK};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv6Addr};

#[derive(Clone, Default, PartialEq, Serialize)]
pub struct NetworkStatus {
    pub interface: Option<String>,
    pub address: Option<Ipv6Addr>,
    pub prefix: Option<Ipv6Addr>,
}

#[derive(Clone, Copy, Debug)]
struct Address {
    index: u32,
    ip: Ipv6Addr,
}

impl Address {
    fn key(self) -> (u32, Ipv6Addr) {
        (self.index, prefix(self.ip))
    }

    fn extract(msg: AddressMessage, interface: Option<u32>) -> Option<Self> {
        let index = msg.header.index;
        if msg.header.family != AddressFamily::Inet6
            || interface.is_some_and(|i| i != index)
            || msg.header.flags.iter().any(|flag| {
                matches!(
                    flag,
                    AddressHeaderFlag::Tentative
                        | AddressHeaderFlag::Deprecated
                        | AddressHeaderFlag::Dadfailed
                )
            })
        {
            return None;
        }
        let ip = msg
            .attributes
            .into_iter()
            .find_map(|attribute| match attribute {
                AddressAttribute::Address(IpAddr::V6(ip)) => Some(ip),
                _ => None,
            })?;
        if ip.is_unspecified()
            || ip.is_loopback()
            || ip.is_multicast()
            || ip.is_unicast_link_local()
        {
            return None;
        }
        Some(Self { index, ip })
    }
}

#[derive(Default)]
pub struct NetlinkMonitor {
    known: HashSet<(u32, Ipv6Addr)>,
    selected: Option<(u32, Ipv6Addr)>,
}

impl NetlinkMonitor {
    fn select(&mut self, addresses: &[Address]) -> Option<Ipv6Addr> {
        // Prefer public addresses and keep the active interface. A newly added
        // prefix on that interface wins during renumbering, but renewals do not.
        let best = addresses.iter().min_by_key(|addr| {
            let key = addr.key();
            (
                addr.ip.is_unique_local(),
                self.selected.is_some_and(|(idx, _)| idx != addr.index),
                self.known.contains(&key),
                self.selected != Some(key),
                addr.index,
                addr.ip,
            )
        });
        self.known = addresses.iter().map(|addr| addr.key()).collect();
        self.selected = best.map(|addr| addr.key());
        best.map(|addr| addr.ip)
    }

    async fn snapshot(&mut self, name: Option<&str>) -> Result<NetworkStatus> {
        let (connection, handle, _) = rtnetlink::new_connection()?;
        tokio::spawn(connection);

        // A dial-up or tunnel interface can return under a different index.
        // Resolve names for each snapshot, even after a listener reconnect.
        let mut links = handle.link().get().execute();
        let mut names = HashMap::new();
        while let Some(link) = links.try_next().await? {
            for attr in link.attributes {
                if let LinkAttribute::IfName(ifname) = attr {
                    names.insert(link.header.index, ifname);
                    break;
                }
            }
        }
        let interface = match name {
            None => None,
            Some(name) => {
                let Some(index) = names
                    .iter()
                    .find_map(|(idx, n)| (n == name).then_some(*idx))
                else {
                    self.select(&[]);
                    return Ok(NetworkStatus {
                        interface: Some(name.to_owned()),
                        ..Default::default()
                    });
                };
                Some(index)
            }
        };
        let mut stream = handle.address().get().execute();
        let mut addresses = Vec::new();
        while let Some(msg) = stream.try_next().await? {
            if let Some(addr) = Address::extract(msg, interface) {
                addresses.push(addr);
            }
        }
        let address = self.select(&addresses);
        let interface = self
            .selected
            .and_then(|(idx, _)| names.remove(&idx))
            .or_else(|| name.map(str::to_owned));
        Ok(NetworkStatus {
            interface,
            address,
            prefix: address.map(prefix),
        })
    }

    pub async fn run(
        &mut self,
        interface: Option<&str>,
        mut observe: impl FnMut(NetworkStatus),
    ) -> Result<()> {
        let mut socket = TokioSocket::new(0)?;
        // A rename can move an existing address into or out of the filter.
        socket
            .socket_mut()
            .bind(&SocketAddr::new(0, RTMGRP_LINK | RTMGRP_IPV6_IFADDR))?;
        loop {
            observe(self.snapshot(interface).await?);

            // Notifications are invalidations, including removals and flag changes.
            // Drain a bounded burst before reading the latest state from the kernel.
            socket.recv_from_full().await?;
            for _ in 0..255 {
                match socket.recv_from_full().now_or_never() {
                    Some(result) => {
                        result?;
                    }
                    None => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(index: u32, ip: &str) -> Address {
        Address {
            index,
            ip: ip.parse().unwrap(),
        }
    }

    #[test]
    fn renewals_do_not_change_selection_but_new_prefix_and_removal_do() {
        let mut monitor = NetlinkMonitor::default();
        let a = address(1, "2001:db8:a::1");
        let b = address(1, "2001:db8:b::1");
        let c = address(1, "2001:db8:c::1");
        let b2 = address(1, "2001:db8:b::2");
        let other = address(2, "2001:db8:1::1");
        assert_eq!(monitor.select(&[b, a]), Some(a.ip));
        assert_eq!(monitor.select(&[a, b, b2, other]), Some(a.ip));
        assert_eq!(monitor.select(&[b, c, a, other]), Some(c.ip));
        assert_eq!(monitor.select(&[other, a, c, b]), Some(c.ip));
        assert_eq!(monitor.select(&[a, b, other]), Some(a.ip));
        assert_eq!(monitor.select(&[other]), Some(other.ip));
        assert_eq!(monitor.select(&[]), None);
    }

    #[test]
    fn prefer_global_over_local_addresses() {
        let mut monitor = NetlinkMonitor::default();
        let local = address(1, "fd12:3456::1");
        let global = address(2, "2001:db8::1");
        assert_eq!(monitor.select(&[local]), Some(local.ip));
        assert_eq!(monitor.select(&[local, global]), Some(global.ip));
    }

    #[test]
    fn only_usable_addresses_on_the_selected_interface_qualify() {
        let mut msg = AddressMessage::default();
        msg.header.index = 4;
        msg.header.family = AddressFamily::Inet6;
        msg.attributes
            .push(AddressAttribute::Address("2001:db8::1".parse().unwrap()));
        assert!(Address::extract(msg.clone(), Some(4)).is_some());
        assert!(Address::extract(msg.clone(), Some(5)).is_none());
        for flag in [
            AddressHeaderFlag::Tentative,
            AddressHeaderFlag::Deprecated,
            AddressHeaderFlag::Dadfailed,
        ] {
            msg.header.flags = vec![flag];
            assert!(Address::extract(msg.clone(), None).is_none());
        }
    }

    #[tokio::test]
    async fn missing_named_interface_never_falls_back_to_another_link() {
        let mut monitor = NetlinkMonitor::default();
        let name = "missing-interface";
        let snapshot = monitor.snapshot(Some(name)).await.unwrap();
        assert_eq!(snapshot.interface.as_deref(), Some(name));
        assert_eq!(snapshot.address, None);
        assert_eq!(snapshot.prefix, None);
    }
}
