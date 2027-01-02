//! A home router on loopback that answers PCP, NAT-PMP and UPnP, remembers
//! everything it was asked for, and can be made to refuse, hang or restart.
//! Shared with `apps/server/tests` through a `#[path]` module.
#![allow(dead_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use swarm_p2p::port_mapping::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Behavior {
    Works,
    Refuses,
    /// Takes the request and never answers.
    Hangs,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Mapping {
    pub protocol: &'static str,
    pub external_port: u16,
    pub client: Ipv4Addr,
    pub internal_port: u16,
    pub description: String,
    pub lease: u32,
    pub nonce: Option<[u8; 12]>,
}

/// One request to open a port, whether or not it was granted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Asked {
    pub protocol: &'static str,
    pub internal_port: u16,
    pub lease: u32,
}

pub struct State {
    pub external_ip: Ipv4Addr,
    pub pcp: Behavior,
    pub nat_pmp: Behavior,
    pub upnp: Behavior,
    /// UPnP opens the port but the answer never arrives.
    pub upnp_loses_answers: bool,
    pub upnp_only_permanent: bool,
    /// UPnP opens the port, but forever.
    pub upnp_ignores_leases: bool,
    /// UPnP cannot say who has a port, and answers with an error.
    pub upnp_lookups_fail: bool,
    /// UPnP answers are full of namespaces, and of elements that inherit them.
    pub upnp_bloats_description: bool,
    pub upnp_bloats_replies: bool,
    pub mappings: Vec<Mapping>,
    pub asked: Vec<Asked>,
    /// Every packet and connection, of any kind.
    pub contacts: usize,
}

pub struct FakeRouter {
    state: Arc<Mutex<State>>,
    router: Router,
}

impl FakeRouter {
    /// `speaks` is what the router supports: any of "pcp", "nat-pmp", "upnp".
    pub async fn start(external_ip: Ipv4Addr, speaks: &[&str]) -> Self {
        let behavior = |name| {
            if speaks.contains(&name) {
                Behavior::Works
            } else {
                Behavior::Hangs
            }
        };
        let state = Arc::new(Mutex::new(State {
            external_ip,
            pcp: behavior("pcp"),
            nat_pmp: behavior("nat-pmp"),
            upnp: behavior("upnp"),
            upnp_loses_answers: false,
            upnp_only_permanent: false,
            upnp_ignores_leases: false,
            upnp_lookups_fail: false,
            upnp_bloats_description: false,
            upnp_bloats_replies: false,
            mappings: Vec::new(),
            asked: Vec::new(),
            contacts: 0,
        }));
        let localhost = Ipv4Addr::LOCALHOST;
        let mapping_server = UdpSocket::bind((localhost, 0)).await.unwrap();
        let discovery = UdpSocket::bind((localhost, 0)).await.unwrap();
        let http = TcpListener::bind((localhost, 0)).await.unwrap();
        let at = |port| SocketAddrV4::new(localhost, port);
        let router = Router {
            client: localhost,
            mapping_server: Some(at(mapping_server.local_addr().unwrap().port())),
            discovery: at(discovery.local_addr().unwrap().port()),
            trusted: vec![IpAddr::V4(localhost)],
            call_timeout: Duration::from_millis(250),
        };
        let http_port = http.local_addr().unwrap().port();
        tokio::spawn(serve_mapping_protocols(mapping_server, state.clone()));
        tokio::spawn(serve_discovery(discovery, http_port, state.clone()));
        let http_state = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = http.accept().await {
                tokio::spawn(serve_http(stream, http_state.clone()));
            }
        });
        Self { state, router }
    }

    pub fn router(&self) -> Router {
        self.router.clone()
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// A power cut: every mapping is gone.
    pub fn restart(&self) {
        self.state().mappings.clear();
    }

    /// Somebody made a rule that sends `external_port` to `client`, to the
    /// same port number there that SWARM uses.
    pub fn occupy(&self, external_port: u16, client: Ipv4Addr, description: &str) -> Mapping {
        let mapping = Mapping {
            protocol: if external_port == 8548 { "TCP" } else { "UDP" },
            external_port,
            client,
            internal_port: external_port,
            description: description.into(),
            lease: 0,
            nonce: None,
        };
        self.state().mappings.push(mapping.clone());
        mapping
    }

    pub fn open_ports(&self) -> Vec<u16> {
        let state = self.state();
        state.mappings.iter().map(|m| m.external_port).collect()
    }
}

impl State {
    /// Opens `wanted`, or the next free port when somebody else has it.
    fn grant(&mut self, wanted: u16, mut mapping: Mapping) -> u16 {
        let same = |m: &Mapping| {
            m.client == mapping.client
                && m.internal_port == mapping.internal_port
                && m.nonce == mapping.nonce
        };
        self.mappings.retain(|m| !same(m));
        let mut port = wanted.max(1024);
        while self.mappings.iter().any(|m| m.external_port == port) {
            port += 1;
        }
        mapping.external_port = port;
        self.mappings.push(mapping);
        port
    }
}

async fn serve_mapping_protocols(socket: UdpSocket, state: Arc<Mutex<State>>) {
    let mut buf = [0u8; 1100];
    while let Ok((len, from)) = socket.recv_from(&mut buf).await {
        let reply = {
            let mut state = state.lock().unwrap();
            state.contacts += 1;
            match buf[0] {
                2 => answer_pcp(&mut state, &buf[..len]),
                _ => answer_nat_pmp(&mut state, &buf[..len]),
            }
        };
        if let Some(reply) = reply {
            let _ = socket.send_to(&reply, from).await;
        }
    }
}

fn answer_pcp(state: &mut State, request: &[u8]) -> Option<Vec<u8>> {
    let lease = u32::from_be_bytes(request[4..8].try_into().unwrap());
    let nonce: [u8; 12] = request[24..36].try_into().unwrap();
    let internal_port = u16::from_be_bytes([request[40], request[41]]);
    let wanted = u16::from_be_bytes([request[42], request[43]]);
    let protocol = match request[36] {
        17 => "UDP",
        6 => "TCP",
        _ => "other",
    };
    if state.pcp == Behavior::Works && lease > 0 {
        state.asked.push(Asked {
            protocol,
            internal_port,
            lease,
        });
    }
    let mut reply = request.to_vec();
    reply[1] |= 0x80;
    reply[8..24].fill(0);
    match state.pcp {
        Behavior::Hangs if state.nat_pmp == Behavior::Works => {
            return Some(vec![0, 0x80, 0, 1, 0, 0, 0, 0]); // "I only speak version 0"
        }
        Behavior::Hangs => return None,
        Behavior::Refuses => {
            reply[3] = 2; // NOT_AUTHORIZED
            return Some(reply);
        }
        Behavior::Works => {}
    }
    let port = if lease == 0 {
        state.mappings.retain(|m| m.nonce != Some(nonce));
        0
    } else {
        state.grant(
            wanted,
            Mapping {
                protocol,
                external_port: 0,
                client: Ipv4Addr::LOCALHOST,
                internal_port,
                description: String::new(),
                lease,
                nonce: Some(nonce),
            },
        )
    };
    reply[42..44].copy_from_slice(&port.to_be_bytes());
    reply[44..60].copy_from_slice(&state.external_ip.to_ipv6_mapped().octets());
    Some(reply)
}

fn answer_nat_pmp(state: &mut State, request: &[u8]) -> Option<Vec<u8>> {
    let refused = match state.nat_pmp {
        Behavior::Hangs => return None,
        Behavior::Refuses => 2u8,
        Behavior::Works => 0,
    };
    let mut reply = vec![0, request[1] | 0x80, 0, refused, 0, 0, 0, 1];
    if request[1] == 0 {
        reply.extend(state.external_ip.octets());
        return Some(reply);
    }
    let protocol = if request[1] == 1 { "UDP" } else { "TCP" };
    let internal_port = u16::from_be_bytes([request[4], request[5]]);
    let wanted = u16::from_be_bytes([request[6], request[7]]);
    let lease = u32::from_be_bytes(request[8..12].try_into().unwrap());
    let port = if refused != 0 {
        0
    } else if lease == 0 {
        state
            .mappings
            .retain(|m| m.client != Ipv4Addr::LOCALHOST || m.internal_port != internal_port);
        0
    } else {
        state.asked.push(Asked {
            protocol,
            internal_port,
            lease,
        });
        state.grant(
            wanted,
            Mapping {
                protocol,
                external_port: 0,
                client: Ipv4Addr::LOCALHOST,
                internal_port,
                description: String::new(),
                lease,
                nonce: None,
            },
        )
    };
    reply.extend(internal_port.to_be_bytes());
    reply.extend(port.to_be_bytes());
    reply.extend(lease.to_be_bytes());
    Some(reply)
}

async fn serve_discovery(socket: UdpSocket, http_port: u16, state: Arc<Mutex<State>>) {
    let mut buf = [0u8; 1100];
    while let Ok((_, from)) = socket.recv_from(&mut buf).await {
        let answers = {
            let mut state = state.lock().unwrap();
            state.contacts += 1;
            state.upnp != Behavior::Hangs
        };
        if answers {
            let reply = format!(
                "HTTP/1.1 200 OK\r\nLOCATION: http://127.0.0.1:{http_port}/root.xml\r\n\
                 ST: urn:schemas-upnp-org:service:WANIPConnection:1\r\n\r\n"
            );
            let _ = socket.send_to(reply.as_bytes(), from).await;
        }
    }
}

async fn serve_http(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    let mut request = String::new();
    let mut buf = [0u8; 4096];
    loop {
        let Ok(len @ 1..) = stream.read(&mut buf).await else {
            return;
        };
        request.push_str(&String::from_utf8_lossy(&buf[..len]));
        let Some((head, body)) = request.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        if body.len() >= length {
            break;
        }
    }
    let is_description = request.starts_with("GET /root.xml");
    let mut body = if is_description {
        ROOT_XML.to_string()
    } else {
        let answer = answer_soap(&mut state.lock().unwrap(), &request);
        match answer {
            Some(answer) => answer,
            None => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return;
            }
        }
    };
    let bloats = {
        let state = state.lock().unwrap();
        match is_description {
            true => state.upnp_bloats_description,
            false => state.upnp_bloats_replies,
        }
    };
    if bloats {
        body = bloat(&body);
    }
    let status = if body.contains("UPnPError") {
        "500 Internal Server Error"
    } else {
        "200 OK"
    };
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/xml\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes()).await;
}

fn answer_soap(state: &mut State, request: &str) -> Option<String> {
    state.contacts += 1;
    let argument = |name: &str| {
        let (_, rest) = request.split_once(&format!("<{name}>"))?;
        Some(rest.split_once("</")?.0.to_string())
    };
    let port = |name: &str| argument(name).unwrap().parse::<u16>().unwrap();
    let protocol = argument("NewProtocol");
    let action = request.split_once('#').unwrap().1;
    let action = action.split_once('"').unwrap().0;
    let done = |arguments: String| {
        Some(format!(
            "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">\
             <s:Body><u:{action}Response xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">\
             {arguments}</u:{action}Response></s:Body></s:Envelope>"
        ))
    };
    match action {
        "GetExternalIPAddress" => done(format!(
            "<NewExternalIPAddress>{}</NewExternalIPAddress>",
            state.external_ip
        )),
        "GetSpecificPortMappingEntry" if state.upnp_lookups_fail => soap_error(501),
        "GetSpecificPortMappingEntry" => {
            let wanted = port("NewExternalPort");
            match state.mappings.iter().find(|m| m.external_port == wanted && Some(m.protocol) == protocol.as_deref()) {
                Some(m) => done(format!(
                    "<NewInternalPort>{}</NewInternalPort><NewInternalClient>{}</NewInternalClient>\
                     <NewEnabled>1</NewEnabled><NewPortMappingDescription>{}</NewPortMappingDescription>\
                     <NewLeaseDuration>{}</NewLeaseDuration>",
                    m.internal_port, m.client, m.description, m.lease
                )),
                None => soap_error(714),
            }
        }
        "AddPortMapping" => {
            let protocol = match argument("NewProtocol").unwrap().as_str() {
                "UDP" => "UDP",
                _ => "TCP",
            };
            let mut mapping = Mapping {
                protocol,
                external_port: port("NewExternalPort"),
                client: argument("NewInternalClient").unwrap().parse().unwrap(),
                internal_port: port("NewInternalPort"),
                description: argument("NewPortMappingDescription").unwrap(),
                lease: argument("NewLeaseDuration").unwrap().parse().unwrap(),
                nonce: None,
            };
            state.asked.push(Asked {
                protocol,
                internal_port: mapping.internal_port,
                lease: mapping.lease,
            });
            if state.upnp == Behavior::Refuses {
                return soap_error(606);
            }
            if state.upnp_only_permanent && mapping.lease != 0 {
                return soap_error(725);
            }
            if state.upnp_ignores_leases {
                mapping.lease = 0;
            }
            // Like many real routers, silently replaces what was there.
            state
                .mappings
                .retain(|m| m.external_port != mapping.external_port);
            state.mappings.push(mapping);
            if state.upnp_loses_answers {
                return None;
            }
            done(String::new())
        }
        "DeletePortMapping" if state.upnp == Behavior::Refuses => soap_error(606),
        "DeletePortMapping" => {
            let wanted = port("NewExternalPort");
            state
                .mappings
                .retain(|m| m.external_port != wanted || Some(m.protocol) != protocol.as_deref());
            done(String::new())
        }
        _ => soap_error(401),
    }
}

fn soap_error(code: u16) -> Option<String> {
    Some(format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\">\
         <s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail>\
         <UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>{code}</errorCode>\
         <errorDescription>no</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
    ))
}

/// The same answer with 1000 namespaces on its first element and 1000 more
/// elements in it. Still under 20 KB.
fn bloat(answer: &str) -> String {
    let (start, rest) = answer.split_once("xmlns").unwrap();
    let (rest, end) = rest.rsplit_once("</").unwrap();
    let namespaces: String = (0..1000).map(|i| format!("xmlns:n{i:x}=\"u\" ")).collect();
    let elements = "<a/>".repeat(1000);
    format!("{start}{namespaces}xmlns{rest}{elements}</{end}")
}

const ROOT_XML: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><device>
<deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANConnectionDevice:1</deviceType>
<serviceList><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>
<serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId>
<controlURL>/control</controlURL><eventSubURL>/event</eventSubURL><SCPDURL>/scpd.xml</SCPDURL>
</service></serviceList></device></deviceList></device></deviceList></device></root>"#;
