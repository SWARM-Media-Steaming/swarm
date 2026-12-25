//! Issue #461: after the media server sat unused for a week (still running
//! on the machine, same LAN, no config change) the TV listed it as offline.
//! Restarting the media server made the TV see it again.
//!
//! Expected behavior, derived from the issue, PROTOCOL.md ("On the same LAN,
//! … the media server advertises itself over mDNS, the TV client lists it
//! automatically"), and DNS-SD/mDNS invariants — not from the patch:
//!
//! 1. A process that is still running must remain detectable on the LAN
//!    indefinitely. The owner must not have to restart it for a TV that
//!    already shares the network to find it again.
//! 2. mDNS host records (A/SRV) expire after 120 seconds (RFC 6762 /
//!    mdns-sd). Unsolicited re-announcement, if that is how the server
//!    keeps a silent TV's cache warm, must happen strictly more often than
//!    that TTL. PTR/TXT default to 75 minutes; the host TTL is the tighter
//!    bound a TV that dropped the record actually feels.
//! 3. The only loop that can re-announce is the connectivity supervisor.
//!    Every delay that loop can sleep — including the unused-SWARM dormant
//!    schedule that production logs for this incident were on — must still
//!    give re-announce a chance before host records expire.
//! 4. Loopback-only test/dev listeners must still not advertise, so a
//!    dying test does not leave a phantom "SWARM Media Server" on the LAN.
//! 5. Re-announcing an unchanged network must keep the same instance name,
//!    fingerprint, and ports so the TV treats it as the same server coming
//!    back, not a second server.
//!
//! Production evidence for (3), 2026-10-09 ~20:12 CDT: the GUI process was
//! alive (hourly bandwidth samples, SWARM retries at attempts=1330) until
//! `logging initialized` at 2026-10-10T01:10:42Z, then immediately
//! `advertising media server on the LAN` and a LAN peer from 192.168.0.245.
//! Retries were 10 minutes apart with "nothing is paired through it" —
//! `LinkPolicy::dormant_retry` on an unused unreachable managed link.

use std::path::PathBuf;
use std::time::Duration;
use swarm_server::lan;
use swarm_server::link::LinkPolicy;

// Items 4 and 5 above, and the stopped state, are checked in
// apps/server/src/lan.rs: resolving a record over mDNS needs a host that may
// send multicast, which test machines do not reliably allow.

/// RFC 6762 / mdns-sd `DNS_HOST_TTL`: A and SRV records last two minutes.
const MDNS_HOST_TTL: Duration = Duration::from_secs(120);

fn repo_file(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// The advertised host-record lifetime is two minutes. Anything that is
/// supposed to keep a silent TV from going "offline" has to beat that.
#[test]
fn reannounce_interval_is_strictly_inside_mdns_host_ttl() {
    assert!(
        lan::REANNOUNCE_INTERVAL > Duration::ZERO,
        "REANNOUNCE_INTERVAL must actually fire"
    );
    assert!(
        lan::REANNOUNCE_INTERVAL < MDNS_HOST_TTL,
        "REANNOUNCE_INTERVAL {:?} is not shorter than the 120s mDNS host TTL; a TV that dropped the A/SRV record would still go offline between announcements",
        lan::REANNOUNCE_INTERVAL
    );
}

/// Production #461 was not a healthy 15s health-check loop. The unused
/// managed SWARM link had been unreachable for days, so its retry policy was
/// dormant (10 minutes). That SWARM retry must stay slow, while a separate
/// supervisor wake still services the LAN reannounce deadline.
#[test]
fn supervisor_delay_cannot_starve_reannounce_while_swarm_is_dormant() {
    let policy = LinkPolicy::default();
    assert!(
        policy.health_interval <= lan::REANNOUNCE_INTERVAL,
        "healthy/LAN-only supervisor tick {:?} is slower than REANNOUNCE_INTERVAL {:?}",
        policy.health_interval,
        lan::REANNOUNCE_INTERVAL
    );

    let dormant_delay = policy.retry_delay_for(u32::MAX, true);
    assert!(
        dormant_delay >= Duration::from_secs(10 * 60),
        "unused SWARM should retain its slow dormant retry policy; got {dormant_delay:?}"
    );

    // The reannounce deadline is an independent wake source. Testing the
    // raw dormant retry against the LAN interval would accidentally require
    // polling an unreachable SWARM service every minute.
    let lib = repo_file("apps/server/src/lib.rs");
    let supervisor = lib
        .split("let mut next_pass = tokio::time::Instant::now();")
        .nth(1)
        .expect("supervisor loop with independent next_pass deadline");
    let wait = supervisor
        .split("let announce_in = match last_announce")
        .nth(1)
        .expect("supervisor computes time to LAN reannounce");
    let wait = wait
        .split("tokio::select!")
        .next()
        .expect("supervisor computes its sleep before selecting wake sources");
    assert!(
        wait.contains("next_pass")
            && wait.contains("saturating_duration_since")
            && wait.contains("min(announce_in)"),
        "supervisor sleep must be the earlier of the SWARM pass and LAN reannounce deadline"
    );
    assert!(
        wait.contains("REANNOUNCE_INTERVAL.saturating_sub(last.elapsed())"),
        "LAN wake deadline must be based on elapsed time since last successful announcement"
    );
}

/// The supervisor must re-announce on an *unchanged* network. Refresh-on-
/// address-change is a different bug (stale DHCP) and does not cover a week
/// of sitting still on the same LAN.
#[test]
fn supervisor_reannounces_without_waiting_for_a_network_change() {
    let lib = repo_file("apps/server/src/lib.rs");
    let lan = repo_file("apps/server/src/lan.rs");

    assert!(
        lib.contains("self.lan_service.reannounce()"),
        "supervise_once must call lan_service.reannounce so an idle unchanged network still announces"
    );
    assert!(
        lib.contains("last_announce") && lib.contains("REANNOUNCE_INTERVAL"),
        "the supervisor must track last_announce against REANNOUNCE_INTERVAL"
    );

    let reannounce_idx = lib
        .find("self.lan_service.reannounce()")
        .expect("reannounce call");
    let observe_idx = lib
        .find("watch.observe(swarm_p2p::local_addr::detect_local_ipv4())")
        .expect("address watch");
    assert!(
        reannounce_idx < observe_idx,
        "periodic reannounce must run even when AddressWatch reports no move; it currently sits after the network-change refresh"
    );

    assert!(
        lan.contains("pub fn reannounce(") && lan.contains("pub fn refresh_advertisement("),
        "network-change refresh and idle reannounce are distinct operations"
    );
    let refresh = lan
        .split("pub fn refresh_advertisement")
        .nth(1)
        .expect("refresh_advertisement body");
    let refresh_body = refresh.split("pub fn reannounce").next().unwrap();
    assert!(
        refresh_body.contains("self.reannounce()"),
        "refresh_advertisement must still re-announce after a real network change by calling reannounce()"
    );
}

#[test]
fn last_announce_must_not_advance_when_reannounce_sends_nothing() {
    let lib = repo_file("apps/server/src/lib.rs");
    let haystack = lib
        .split("if last_announce.is_none_or")
        .nth(1)
        .expect("last_announce gate in supervise_once");
    let gate = haystack.split("watch.observe").next().unwrap();
    assert!(
        gate.contains("reannounce()"),
        "the last_announce gate must actually call reannounce"
    );
    // Stamp the clock only after a successful send. `reannounce` returns
    // None when nothing is advertised or mdns-sd rejects the register
    // (daemon thread gone — the restart-shaped failure in #461). Advancing
    // last_announce first would then wait a full interval before trying
    // again, and a dormant supervisor would wait ten minutes.
    let stamp = gate.find("*last_announce = Some");
    let call = gate.find("self.lan_service.reannounce()");
    match (stamp, call) {
        (Some(stamp), Some(call)) => assert!(
            stamp > call,
            "last_announce is advanced before reannounce() returns; a failed send is then treated as a successful interval"
        ),
        _ => panic!("supervise_once must assign last_announce around the reannounce() call"),
    }
}
