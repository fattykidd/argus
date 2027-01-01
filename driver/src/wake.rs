//! Wakes a PC over the network (Wake-on-LAN).

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use tokio::net::UdpSocket;

/// Send the wake message for each address, to the PC's own network and to everyone.
pub async fn wake(mac_addresses: &[String], pc: Option<IpAddr>) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;

    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Some(IpAddr::V4(pc)) = pc {
        // Nearly every home network is a /24. The one above covers the others.
        let [a, b, c, _] = pc.octets();
        targets.push(Ipv4Addr::new(a, b, c, 255));
    }
    let mut result = Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "no network address to wake",
    ));
    for packet in mac_addresses.iter().filter_map(|mac| magic_packet(mac)) {
        for target in &targets {
            let sent = socket.send_to(&packet, SocketAddr::from((*target, 9))).await;
            // One that gets through is enough.
            result = result.or(sent.map(|_| ()));
        }
    }
    result
}

/// Six times FF, then the address sixteen times.
fn magic_packet(mac: &str) -> Option<Vec<u8>> {
    let mac: Vec<u8> = mac
        .split(':')
        .map(|part| u8::from_str_radix(part, 16))
        .collect::<Result<_, _>>()
        .ok()?;
    (mac.len() == 6).then(|| [vec![0xff; 6], mac.repeat(16)].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_wake_message() {
        let packet = magic_packet("04:42:1a:07:bd:b2").unwrap();
        assert_eq!(packet.len(), 102);
        assert_eq!(packet[..6], [0xff; 6]);
        assert_eq!(packet[96..], [0x04, 0x42, 0x1a, 0x07, 0xbd, 0xb2]);
    }

    #[test]
    fn rejects_a_broken_address() {
        assert_eq!(magic_packet("04:42:1a"), None);
        assert_eq!(magic_packet("hello"), None);
    }

    #[tokio::test]
    async fn says_so_when_there_is_nothing_to_wake() {
        assert!(wake(&[], None).await.is_err());
    }
}
