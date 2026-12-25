//! Decides which callers from the internet may start a handshake.
//!
//! The home router can forward the main listener's port to the internet, where
//! anyone can start handshakes and never finish them. The number under way at
//! once is limited, and so is what one caller can do to the others:
//!
//! - One address only gets a few places.
//! - At a limit, a newcomer takes the place of the oldest unfinished handshake,
//!   which has had time enough. Stuck ones never keep an approved device out.
//! - Nobody gets that far with an address that is not theirs.

use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};
use swarm_media::serve::is_lan_ip;
use tokio::sync::oneshot;

const MAX_HANDSHAKES: usize = 64;
const MAX_PER_ADDRESS: usize = 8;
/// With this many under way, a caller first has to prove its address is real,
/// which costs it a round trip and this server no memory. Not more than either
/// limit above, so whoever takes somebody's place has proven its address.
const MAX_UNPROVEN: usize = 8;
/// How long a handshake may keep its place when others need it. Several round
/// trips on a slow connection, and few enough new handshakes for a flood of
/// them to cost next to nothing.
const FAIR_CHANCE: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct HandshakeGate {
    /// The oldest one first.
    under_way: Vec<UnderWay>,
}

struct UnderWay {
    /// `None` when the router hides who is calling.
    address: Option<IpAddr>,
    started: Instant,
    place: oneshot::Sender<()>,
}

pub(crate) enum Entry {
    /// To be held until the handshake is over. Resolves when another caller
    /// needs the place, which ends the handshake.
    Enter(oneshot::Receiver<()>),
    ProveAddress,
    /// No place yet. Clients repeat an unanswered request by themselves.
    Wait,
}

impl HandshakeGate {
    /// Asks for a place for a caller from outside the home network. `proven`
    /// is whether it receives what is sent to its address.
    pub(crate) fn enter(&mut self, ip: IpAddr, proven: bool, now: Instant) -> Entry {
        self.under_way.retain(|other| !other.place.is_closed());
        if self.under_way.len() >= MAX_UNPROVEN && !proven {
            return Entry::ProveAddress;
        }
        // An outside caller with an address from inside is one the router put
        // its own address on, like on all the others it forwards.
        let address = (!is_lan_ip(ip)).then(|| one_customer(ip));
        let same = |other: &UnderWay| address.is_some() && other.address == address;
        let oldest = if self.under_way.iter().filter(|other| same(other)).count() >= MAX_PER_ADDRESS
        {
            self.under_way.iter().position(same)
        } else {
            (self.under_way.len() >= MAX_HANDSHAKES).then_some(0)
        };
        if let Some(oldest) = oldest {
            if now.duration_since(self.under_way[oldest].started) < FAIR_CHANCE {
                return Entry::Wait;
            }
            self.under_way.remove(oldest);
        }
        let (place, displaced) = oneshot::channel();
        self.under_way.push(UnderWay {
            address,
            started: now,
            place,
        });
        Entry::Enter(displaced)
    }
}

/// What a single internet customer has: an IPv4 address, or a whole /64 of
/// IPv6 addresses.
fn one_customer(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64)),
        ip => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Handshakes that start and never finish. Returns how many got a place,
    /// which they keep for as long as the receivers are held.
    fn stall(
        gate: &mut HandshakeGate,
        calls: usize,
        ip: impl Fn(usize) -> String,
        now: Instant,
    ) -> Vec<oneshot::Receiver<()>> {
        let mut places = Vec::new();
        for call in 0..calls {
            if let Entry::Enter(place) = gate.enter(ip(call).parse().unwrap(), true, now) {
                places.push(place);
            }
        }
        places
    }

    #[test]
    fn stuck_handshakes_do_not_keep_others_out() {
        let device = "203.0.113.7".parse().unwrap();
        let router = "192.168.1.1".parse().unwrap();
        type Ip = fn(usize) -> String;
        // Who gets stuck, how many of them get in, who calls next, and whether
        // that one has to wait until the oldest has had its chance.
        let cases: [(&str, Ip, usize, IpAddr, bool); 5] = [
            ("one address", |_| "198.51.100.1".into(), 8, device, false),
            (
                "one IPv6 customer",
                |i| format!("2001:db8::{i:x}"),
                8,
                device,
                false,
            ),
            (
                "the caller itself",
                |_| "203.0.113.7".into(),
                8,
                device,
                true,
            ),
            (
                "many addresses",
                |i| format!("198.51.100.{i}"),
                64,
                device,
                true,
            ),
            (
                "many behind the router's address",
                |_| "192.168.1.1".into(),
                64,
                router,
                true,
            ),
        ];
        for (case, ip, expected, next, waits) in cases {
            let mut gate = HandshakeGate::default();
            let start = Instant::now();
            let mut stuck = stall(&mut gate, 100, ip, start);
            assert_eq!(stuck.len(), expected, "{case}");

            let unproven = gate.enter(next, false, start + FAIR_CHANCE);
            assert!(matches!(unproven, Entry::ProveAddress), "{case}");
            let at_once = gate.enter(next, true, start);
            assert_eq!(matches!(at_once, Entry::Wait), waits, "{case}");
            assert!(stuck[0].try_recv() == Err(oneshot::error::TryRecvError::Empty));

            let later = gate.enter(next, true, start + FAIR_CHANCE);
            assert!(matches!(later, Entry::Enter(_)), "{case}");
            let gave_way = stuck[0].try_recv() == Err(oneshot::error::TryRecvError::Closed);
            assert_eq!(
                gave_way, waits,
                "{case}: only the oldest, and only if needed"
            );
            assert!(stuck[1].try_recv() == Err(oneshot::error::TryRecvError::Empty));

            // A finished handshake leaves its place at once.
            drop((stuck, at_once, later));
            assert_eq!(stall(&mut gate, 100, ip, start).len(), expected, "{case}");
        }
    }
}
