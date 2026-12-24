//! Devices on the LAN, for the page's device picker. Read-only and best
//! effort: every source may be missing (another firmware, a test machine),
//! and then it adds nothing.
//!
//! Who is there comes from the kernel's ARP table (online now), dnsmasq's
//! leases and the firmware's reserved addresses. A name comes from, in this
//! order: the name the user gave the device in the firmware
//! (`custom_clientlist`), the host name of its lease or reservation, and
//! the name networkmap found.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use ratatoskr_sys::Runner;

use crate::router;

const ARP: &str = "/proc/net/arp";
const LEASES: &str = "/var/lib/misc/dnsmasq.leases";
const NETWORKMAP: &str = "/jffs/nmp_cl_json.js";
/// Larger files are not read: no source comes near it.
const MAX_FILE: u64 = 1 << 20;
/// The page lists at most this many devices.
const MAX_HOSTS: usize = 128;
const MAX_NAME: usize = 64;

/// One device of the LAN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Host {
    pub ip: Ipv4Addr,
    /// Empty when no source names the device.
    pub name: String,
    /// In the ARP table now.
    pub online: bool,
}

/// The text of every source; empty when it could not be read.
#[derive(Debug, Default)]
pub struct Sources {
    /// `/proc/net/arp`.
    pub arp: String,
    /// dnsmasq's lease file.
    pub leases: String,
    /// nvram `dhcp_staticlist`.
    pub reserved: String,
    /// nvram `custom_clientlist`.
    pub custom: String,
    /// networkmap's client list (JSON).
    pub networkmap: String,
    /// The LAN bridge; `br0` when empty.
    pub lan_if: String,
    /// The router's LAN address and netmask: devices outside are left out.
    pub lan_ip: Option<Ipv4Addr>,
    pub netmask: Option<Ipv4Addr>,
}

/// `AA:BB:CC:DD:EE:FF`; none for anything else and for the all-zero address.
fn mac(s: &str) -> Option<String> {
    let s = s.trim();
    let shaped = s.len() == 17
        && s.bytes()
            .enumerate()
            .all(|(i, b)| if i % 3 == 2 { b == b':' } else { b.is_ascii_hexdigit() });
    (shaped && s != "00:00:00:00:00:00").then(|| s.to_ascii_uppercase())
}

fn clean(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect()
}

/// `IP  HWtype  Flags  HWaddress  Mask  Device`: the complete entries of `lan_if`.
fn arp(text: &str, lan_if: &str) -> Vec<(Ipv4Addr, String)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [ip, _, flags, hw, _, dev] = fields[..] else {
                return None;
            };
            let flags = u32::from_str_radix(flags.trim_start_matches("0x"), 16).ok()?;
            // ATF_COM: the entry has an answer.
            (dev == lan_if && flags & 0x2 != 0).then_some(())?;
            Some((ip.parse().ok()?, mac(hw)?))
        })
        .collect()
}

/// `expiry MAC IP hostname client-id`; a host name of `*` is none. IPv6
/// leases do not parse as IPv4 and drop out.
fn leases(text: &str) -> Vec<(Ipv4Addr, String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace().skip(1);
            let (hw, ip, name) = (mac(f.next()?)?, f.next()?.parse().ok()?, f.next().unwrap_or("*"));
            Some((ip, hw, if name == "*" { String::new() } else { clean(name) }))
        })
        .collect()
}

/// `<MAC>IP>DNS>hostname`, the last two optional; older firmware has
/// `<MAC>IP>hostname`.
fn reserved(text: &str) -> Vec<(Ipv4Addr, String, String)> {
    text.split('<')
        .filter_map(|entry| {
            let mut f = entry.split('>');
            let (hw, ip) = (mac(f.next()?)?, f.next()?.trim().parse().ok()?);
            let name = f
                .map(str::trim)
                .find(|s| !s.is_empty() && s.parse::<Ipv4Addr>().is_err())
                .map(clean)
                .unwrap_or_default();
            Some((ip, hw, name))
        })
        .collect()
}

/// `<name>MAC>group>type>…`: the names the user gave, by MAC.
fn custom(text: &str) -> BTreeMap<String, String> {
    text.split('<')
        .filter_map(|entry| {
            let mut f = entry.split('>');
            let (name, hw) = (clean(f.next()?), mac(f.next()?)?);
            (!name.is_empty()).then_some((hw, name))
        })
        .collect()
}

/// `{"<MAC>": {"name": …}}`: the names networkmap found, by MAC.
fn networkmap(text: &str) -> BTreeMap<String, String> {
    let Ok(Value::Object(clients)) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    clients
        .iter()
        .filter_map(|(key, client)| {
            let name = clean(client.get("name")?.as_str()?);
            (!name.is_empty()).then_some((mac(key)?, name))
        })
        .collect()
}

/// A device address a rule can forward to: private, inside the LAN subnet
/// when that is known, and not the router, the network or the broadcast.
fn usable(ip: Ipv4Addr, src: &Sources) -> bool {
    if !ip.is_private() || Some(ip) == src.lan_ip {
        return false;
    }
    let (Some(lan), Some(mask)) = (src.lan_ip, src.netmask) else {
        return true;
    };
    let (ip, lan, mask) = (u32::from(ip), u32::from(lan), u32::from(mask));
    ip & mask == lan & mask && ip & !mask != 0 && ip & !mask != !mask
}

#[derive(Default)]
struct Seen {
    mac: String,
    name: String,
    online: bool,
}

/// The devices `src` knows: online ones first, then named ones, then by address.
#[must_use]
pub fn merge(src: &Sources) -> Vec<Host> {
    let lan_if = if src.lan_if.is_empty() {
        "br0"
    } else {
        src.lan_if.as_str()
    };
    let mut seen: BTreeMap<Ipv4Addr, Seen> = BTreeMap::new();
    for (ip, hw) in arp(&src.arp, lan_if) {
        seen.insert(
            ip,
            Seen {
                mac: hw,
                online: true,
                ..Seen::default()
            },
        );
    }
    // A lease or a reservation adds a device that is off now, and a host name.
    for (ip, hw, name) in leases(&src.leases).into_iter().chain(reserved(&src.reserved)) {
        let entry = seen.entry(ip).or_insert_with(|| Seen {
            mac: hw.clone(),
            ..Seen::default()
        });
        // The address may belong to another device by now: the ARP table knows.
        if entry.mac == hw && entry.name.is_empty() {
            entry.name = name;
        }
    }
    let (custom, known) = (custom(&src.custom), networkmap(&src.networkmap));
    let mut hosts: Vec<Host> = seen
        .into_iter()
        .filter(|(ip, _)| usable(*ip, src))
        .map(|(ip, e)| {
            let name = custom
                .get(&e.mac)
                .or(Some(&e.name).filter(|n| !n.is_empty()))
                .or_else(|| known.get(&e.mac))
                .cloned()
                .unwrap_or_default();
            Host {
                ip,
                name,
                online: e.online,
            }
        })
        .collect();
    hosts.sort_by_key(|h| (!h.online, h.name.is_empty(), h.ip));
    hosts.truncate(MAX_HOSTS);
    hosts
}

/// A source file as text; empty when it is missing, too large or unreadable.
fn read(path: &str) -> String {
    let path = Path::new(path);
    match std::fs::metadata(path) {
        // Files under /proc report a length of 0.
        Ok(m) if m.len() <= MAX_FILE => std::fs::read(path)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// The devices of the router's LAN. Never fails: a source that cannot be
/// read adds nothing, and the page still takes an address typed by hand.
#[must_use]
pub fn hosts(runner: &dyn Runner) -> Vec<Host> {
    let nv = |key: &str| router::nvram(runner, key).unwrap_or_default();
    merge(&Sources {
        arp: read(ARP),
        leases: read(LEASES),
        reserved: nv("dhcp_staticlist"),
        custom: nv("custom_clientlist"),
        networkmap: read(NETWORKMAP),
        lan_if: nv("lan_ifname"),
        lan_ip: nv("lan_ipaddr").parse().ok(),
        netmask: nv("lan_netmask").parse().ok(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARP_TABLE: &str = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.77.10    0x1         0x2         02:00:00:00:00:0a     *        br0
192.168.77.20    0x1         0x2         02:00:00:00:00:14     *        br0
192.168.77.30    0x1         0x0         00:00:00:00:00:00     *        br0
192.168.77.40    0x1         0x2         02:00:00:00:00:28     *        br0
192.168.77.1     0x1         0x2         02:00:00:00:00:01     *        br0
198.51.100.1     0x1         0x2         02:00:00:00:00:fe     *        eth0
192.168.99.5     0x1         0x2         02:00:00:00:00:63     *        br1
";

    fn sources() -> Sources {
        Sources {
            arp: ARP_TABLE.into(),
            leases: "86400 02:00:00:00:00:0a 192.168.77.10 nas-box 01:02:00:00:00:00:0a\n\
                     3600 02:00:00:00:00:32 192.168.77.50 * *\n\
                     7200 02:00:00:00:00:3c 192.168.77.60 printer *\n\
                     duid 00:01:00:01:aa:bb:cc:dd:02:00:00:00:00:01\n\
                     900 123456 fd00::10 v6-only 00:01:00:01\n"
                .into(),
            reserved: "<02:00:00:00:00:14>192.168.77.20>>media-box<02:00:00:00:00:46>192.168.77.70>192.168.77.1><02:00:00:00:00:50>192.168.77.80>old-style"
                .into(),
            custom: "客厅电视>02:00:00:00:00:28>0>11>><My NAS>02:00:00:00:00:0A>0>4>>".into(),
            networkmap: r#"{"02:00:00:00:00:3C":{"mac":"02:00:00:00:00:3C","name":"Printer Co"},
                            "02:00:00:00:00:32":{"mac":"02:00:00:00:00:32","name":"Sensor"},
                            "02:00:00:00:00:46":{"name":""}}"#
                .into(),
            lan_if: "br0".into(),
            lan_ip: "192.168.77.1".parse().ok(),
            netmask: "255.255.255.0".parse().ok(),
        }
    }

    fn row(hosts: &[Host], ip: &str) -> Option<(String, bool)> {
        hosts
            .iter()
            .find(|h| h.ip.to_string() == ip)
            .map(|h| (h.name.clone(), h.online))
    }

    #[test]
    fn merges_every_source_and_names_by_priority() {
        let hosts = merge(&sources());
        // The user's name wins over the lease's host name.
        assert_eq!(row(&hosts, "192.168.77.10"), Some(("My NAS".into(), true)));
        // A reservation names a device the ARP table shows.
        assert_eq!(row(&hosts, "192.168.77.20"), Some(("media-box".into(), true)));
        assert_eq!(row(&hosts, "192.168.77.40"), Some(("客厅电视".into(), true)));
        // Off now: from the lease alone; `*` is no name, so networkmap's counts.
        assert_eq!(row(&hosts, "192.168.77.50"), Some(("Sensor".into(), false)));
        // The lease's host name wins over networkmap's.
        assert_eq!(row(&hosts, "192.168.77.60"), Some(("printer".into(), false)));
        // A reservation with a DNS server and no name, and an old-style one with a name.
        assert_eq!(row(&hosts, "192.168.77.70"), Some((String::new(), false)));
        assert_eq!(row(&hosts, "192.168.77.80"), Some(("old-style".into(), false)));
        // Incomplete entries, the router, other interfaces and IPv6 leases are left out.
        for gone in ["192.168.77.30", "192.168.77.1", "198.51.100.1", "192.168.99.5"] {
            assert_eq!(row(&hosts, gone), None, "{gone}");
        }
        assert_eq!(hosts.len(), 7);
    }

    #[test]
    fn online_devices_come_first_then_named_ones() {
        let order: Vec<String> = merge(&sources()).iter().map(|h| h.ip.to_string()).collect();
        assert_eq!(
            order,
            [
                "192.168.77.10",
                "192.168.77.20",
                "192.168.77.40",
                "192.168.77.50",
                "192.168.77.60",
                "192.168.77.80",
                "192.168.77.70"
            ]
        );
    }

    #[test]
    fn a_stale_lease_does_not_name_the_device_that_holds_the_address_now() {
        let mut src = sources();
        src.leases = "60 02:00:00:00:00:99 192.168.77.40 someone-else *\n".into();
        src.custom = String::new();
        assert_eq!(row(&merge(&src), "192.168.77.40"), Some((String::new(), true)));
    }

    #[test]
    fn missing_sources_and_bad_text_add_nothing() {
        assert_eq!(merge(&Sources::default()), []);
        let src = Sources {
            arp: "header\ngarbage line\n192.168.77.9 0x1 zz 02:00:00:00:00:09 * br0\n".into(),
            leases: "x\n1 nomac 192.168.77.8 n *\n".into(),
            reserved: "<bad>192.168.77.7><02:00:00:00:00:07>not-an-ip>".into(),
            custom: "<>02:00:00:00:00:07><name>nomac>".into(),
            networkmap: "not json".into(),
            ..Sources::default()
        };
        assert_eq!(merge(&src), []);
    }

    #[test]
    fn without_a_lan_address_any_private_address_counts_and_the_list_is_bounded() {
        let mut arp = String::from("header\n");
        for i in 0..200u32 {
            let (hi, lo) = (i / 250, i % 250 + 2);
            arp.push_str(&format!("10.0.{hi}.{lo} 0x1 0x2 02:00:00:00:{hi:02x}:{lo:02x} * br0\n"));
        }
        arp.push_str("203.0.113.9 0x1 0x2 02:00:00:00:ff:09 * br0\n");
        let hosts = merge(&Sources {
            arp,
            ..Sources::default()
        });
        assert_eq!(hosts.len(), MAX_HOSTS);
        assert!(hosts.iter().all(|h| h.ip.is_private()));
    }

    #[test]
    fn names_lose_control_characters_and_extra_length() {
        let src = Sources {
            arp: "header\n192.168.77.10 0x1 0x2 02:00:00:00:00:0a * br0\n".into(),
            custom: format!("<a\u{7}b{}>02:00:00:00:00:0A>0>0>>", "x".repeat(100)),
            ..Sources::default()
        };
        let name = &merge(&src)[0].name;
        assert!(name.starts_with("ab") && name.chars().count() == MAX_NAME, "{name}");
    }
}
