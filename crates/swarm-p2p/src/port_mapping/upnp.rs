//! Finds the home router with UPnP, and guards what it answers.
//!
//! The search goes to the whole home network and any device there can answer
//! it, so an answer is only a claim:
//!
//! - Only the router's own address ([`Router::trusted`]) counts: as the sender
//!   of an answer, and for the links to the description and to the calls.
//! - `igd-next` makes the calls but does not do the search, because it would
//!   parse whatever it is sent. Its XML parser copies every namespace in scope
//!   into every element: a few kilobytes can take up gigabytes, and no time
//!   limit interrupts it. So descriptions are read as plain text here, and
//!   [`Guarded`] only lets small and simple replies through to that parser.

use super::{MapError, Router};
use igd_next::aio::{tokio::Tokio, Gateway, Provider};
use igd_next::RequestError;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UdpSocket};

const SEARCH_TARGETS: [&str; 3] = [
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
/// The services that open ports.
const SERVICES: [&str; 3] = [
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
];
/// The arguments the UPnP standard gives the calls that change something, so
/// the router's own description of them is not needed.
const ADD_ARGUMENTS: [&str; 8] = [
    "NewRemoteHost",
    "NewExternalPort",
    "NewProtocol",
    "NewInternalPort",
    "NewInternalClient",
    "NewEnabled",
    "NewPortMappingDescription",
    "NewLeaseDuration",
];
const DELETE_ARGUMENTS: [&str; 3] = ["NewRemoteHost", "NewExternalPort", "NewProtocol"];

const MAX_PATH: usize = 1024;
/// Real descriptions have around 5 KB, with their HTTP headers.
const MAX_DESCRIPTION: u64 = 128 * 1024;
/// Real replies have less than 2 KB and two or three namespaces. At both limits
/// together, parsing one takes a few megabytes.
const MAX_REPLY: usize = 16 * 1024;
const MAX_NAMESPACES: usize = 16;

/// Calls the router like `igd-next` does by itself, but refuses a reply that
/// could be expensive to parse.
#[derive(Clone, Debug)]
pub(super) struct Guarded;

impl Provider for Guarded {
    async fn send_async(url: &str, action: &str, body: &str) -> Result<String, RequestError> {
        let reply = Tokio::send_async(url, action, body).await?;
        let simple = reply.len() <= MAX_REPLY
            && reply.matches("xmlns").count() <= MAX_NAMESPACES
            // Both can hide namespaces from the line above: a document type
            // defines its own markup, and a NUL is part of a wider encoding.
            && !reply.contains("<!DOCTYPE")
            && !reply.contains('\0');
        if simple {
            Ok(reply)
        } else {
            let reason = "not a plain UPnP reply".to_string();
            Err(RequestError::InvalidResponse(reason))
        }
    }
}

pub(super) async fn find_gateway(router: &Router) -> Result<Gateway<Guarded>, MapError> {
    router
        .bounded(search(router))
        .await?
        .ok_or(MapError::NoAnswer)
}

async fn search(router: &Router) -> Option<Gateway<Guarded>> {
    let socket = UdpSocket::bind((router.client, 0)).await.ok()?;
    let everyone = router.discovery;
    for target in SEARCH_TARGETS {
        let request = format!(
            "M-SEARCH * HTTP/1.1\r\nHOST: {everyone}\r\nMAN: \"ssdp:discover\"\r\n\
             MX: 1\r\nST: {target}\r\n\r\n"
        );
        socket.send_to(request.as_bytes(), everyone).await.ok()?;
    }
    // Room for any packet, because Windows reports a longer one as an error.
    let mut buf = vec![0u8; 65_536];
    loop {
        let (len, from) = socket.recv_from(&mut buf).await.ok()?;
        if !router.trusted.contains(&from.ip()) {
            continue;
        }
        let answer = String::from_utf8_lossy(&buf[..len]);
        let location = answer.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            let found = name.trim().eq_ignore_ascii_case("location");
            found.then_some(value.trim())
        });
        let Some(place) = location.and_then(|url| Place::on(router, url)) else {
            continue;
        };
        if let Some(gateway) = describe(router, place).await {
            return Some(gateway);
        }
    }
}

/// Reads the device description at `place` for a service that opens ports.
async fn describe(router: &Router, place: Place) -> Option<Gateway<Guarded>> {
    let xml = http_get(&place).await?;
    let base = xml_text(&xml, "URLBase").and_then(|url| place.follow(router, url));
    let base = base.as_ref().unwrap_or(&place);
    let (service_type, control) = elements(&xml, "service").find_map(|service| {
        let service_type = xml_text(service, "serviceType")?;
        let link = xml_text(service, "controlURL").filter(|link| !link.is_empty())?;
        let control = base.follow(router, &link.replace("&amp;", "&"))?;
        SERVICES
            .contains(&service_type)
            .then_some((service_type, control))
    })?;
    let names = |arguments: &[&str]| arguments.iter().map(|name| name.to_string()).collect();
    Some(Gateway {
        addr: SocketAddr::V4(place.server),
        root_url: place.path,
        control_url: format!("http://{}{}", control.server, control.path),
        control_schema_url: String::new(),
        control_schema: [
            ("AddPortMapping".to_string(), names(&ADD_ARGUMENTS)),
            ("DeletePortMapping".to_string(), names(&DELETE_ARGUMENTS)),
        ]
        .into(),
        service_type: service_type.to_string(),
        provider: Guarded,
    })
}

/// Something the router serves over HTTP.
struct Place {
    server: SocketAddrV4,
    path: String,
}

impl Place {
    /// `None` when `url` leads anywhere but to the router.
    fn on(router: &Router, url: &str) -> Option<Self> {
        let rest = without_scheme(url)?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let server = host.parse::<SocketAddrV4>().or_else(|_| {
            let ip = host.parse::<Ipv4Addr>();
            ip.map(|ip| SocketAddrV4::new(ip, 80))
        });
        let server = server.ok()?;
        let trusted = router.trusted.contains(&IpAddr::V4(*server.ip()));
        // It becomes part of a request line.
        let usable = path.len() <= MAX_PATH && path.chars().all(|c| c.is_ascii_graphic());
        (trusted && usable).then(|| Self {
            server,
            path: if path.is_empty() { "/" } else { path }.to_string(),
        })
    }

    /// Where a link found here leads.
    fn follow(&self, router: &Router, link: &str) -> Option<Self> {
        if without_scheme(link).is_some() {
            return Self::on(router, link);
        }
        let folder = match link.starts_with('/') {
            true => "",
            false => {
                let path = self.path.split('?').next()?;
                &path[..=path.rfind('/')?]
            }
        };
        Self::on(router, &format!("http://{}{folder}{link}", self.server))
    }
}

fn without_scheme(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_at_checked("http://".len())?;
    scheme.eq_ignore_ascii_case("http://").then_some(rest)
}

/// The document at `place`, or as much of it as the size limit allows.
async fn http_get(place: &Place) -> Option<String> {
    let Place { server, path } = place;
    let mut stream = TcpStream::connect(server).await.ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {server}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.ok()?;
    let mut reply = BufReader::new(stream.take(MAX_DESCRIPTION));
    if next_line(&mut reply).await?.split(' ').nth(1) != Some("200") {
        return None;
    }
    let mut length = u64::MAX;
    let mut chunked = false;
    loop {
        let line = next_line(&mut reply).await?.to_ascii_lowercase();
        match line.split_once(':') {
            Some(("content-length", value)) => length = value.trim().parse().ok()?,
            Some(("transfer-encoding", value)) => chunked = value.contains("chunked"),
            None if line.is_empty() => break,
            _ => {}
        }
    }
    let mut body = Vec::new();
    if !chunked {
        reply.take(length).read_to_end(&mut body).await.ok()?;
        return Some(String::from_utf8_lossy(&body).into_owned());
    }
    loop {
        let size = next_line(&mut reply).await?;
        let size = u64::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        if size == 0 {
            return Some(String::from_utf8_lossy(&body).into_owned());
        }
        (&mut reply).take(size).read_to_end(&mut body).await.ok()?;
        next_line(&mut reply).await?;
    }
}

/// `None` at the end of the connection.
async fn next_line(reply: &mut (impl AsyncBufRead + Unpin)) -> Option<String> {
    let mut line = Vec::new();
    let len = reply.read_until(b'\n', &mut line).await.ok()?;
    (len > 0).then(|| String::from_utf8_lossy(&line).trim().to_string())
}

/// The text of the first `<name>` element, for the flat answers UPnP gives.
pub(super) fn xml_text<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    elements(xml, name).next().map(str::trim)
}

/// What is in each `<name>` element, for elements that never contain another
/// one of the same name. Goes through `xml` once, whatever it consists of.
fn elements<'a>(xml: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || loop {
        let (attributes, after) = rest.split_once(&open)?.1.split_once('>')?;
        rest = after;
        if attributes.starts_with(|c: char| c != '/' && !c.is_ascii_whitespace()) {
            continue; // the name goes on, so it is another one
        }
        if attributes.ends_with('/') {
            return Some("");
        }
        let (inside, after) = rest.split_once(&close)?;
        rest = after;
        return Some(inside);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::net::TcpListener;

    /// What the router at `here` is called on after it answered the request
    /// for its description with `reply`.
    async fn control_url(http: TcpListener, reply: String) -> Option<String> {
        let here = http.local_addr().unwrap();
        let router = Router {
            client: Ipv4Addr::LOCALHOST,
            mapping_server: None,
            discovery: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9),
            trusted: vec![here.ip()],
            call_timeout: Duration::from_secs(5),
        };
        let place = Place::on(&router, &format!("http://{here}/igd/root.xml?v=/1"));
        let answer = async {
            let (mut stream, _) = http.accept().await.unwrap();
            let mut request = [0u8; 1000];
            let _ = stream.read(&mut request).await.unwrap();
            // The reader may have enough before the end.
            let _ = stream.write_all(reply.as_bytes()).await;
        };
        let found = router.bounded(describe(&router, place.unwrap()));
        let (found, ()) = tokio::join!(found, answer);
        found.expect("hung").map(|gateway| gateway.to_string())
    }

    #[tokio::test]
    async fn follows_a_description_only_to_the_router() {
        let service = |link: &str| {
            format!(
                "<root><serviceList><service><serviceType>urn:other:1</serviceType>\
                 <controlURL>/other</controlURL></service><service >\n<serviceType>\n\
                 urn:schemas-upnp-org:service:WANIPConnection:2 </serviceType>\
                 <SCPDURL/><controlURL>{link}</controlURL></service></serviceList></root>"
            )
        };
        let base = |url: &str| format!("<URLBase>{url}</URLBase>{}", service("ctl"));
        let plain = |xml: String| format!("HTTP/1.1 200 OK\r\n\r\n{xml}");
        let chunked = |xml: String| {
            let (a, b) = xml.split_at(100);
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked";
            format!(
                "{head}\r\n\r\n64\r\n{a}\r\n{:X};x=y\r\n{b}\r\n0\r\n\r\n",
                b.len()
            )
        };
        let flood = "<service><controlURL>".repeat(100_000);
        // HERE is the router's address.
        let cases = [
            ("path", plain(service("/ctl?a=1&amp;b=2")), "/ctl?a=1&b=2"),
            ("relative path", plain(service("ctl")), "/igd/ctl"),
            ("own address", plain(service("HTTP://HERE/ctl")), "/ctl"),
            (
                "base address",
                plain(base("http://HERE/base/")),
                "/base/ctl",
            ),
            (
                "base address elsewhere",
                plain(base("http://192.0.2.1/")),
                "/igd/ctl",
            ),
            ("sent in chunks", chunked(service("/ctl")), "/ctl"),
            ("elsewhere", plain(service("http://192.0.2.1/ctl")), ""),
            ("a name", plain(service("http://router.example/ctl")), ""),
            (
                "user and address",
                plain(service("http://HERE@192.0.2.1/ctl")),
                "",
            ),
            ("two lines", plain(service("/ctl\r\nX: y")), ""),
            (
                "no such page",
                service("/ctl").replace("<root>", "HTTP/1.1 404 No\r\n\r\n"),
                "",
            ),
            ("too long", plain(flood + &service("/ctl")), ""),
        ];
        for (case, reply, expected) in cases {
            let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let here = http.local_addr().unwrap().to_string();
            let found = control_url(http, reply.replace("HERE", &here)).await;
            let expected = (!expected.is_empty()).then(|| format!("http://{here}{expected}"));
            assert_eq!(found, expected, "{case}");
        }
    }
}
