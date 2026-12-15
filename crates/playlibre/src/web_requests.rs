//! Fetches the web requests server scripts make (`HttpService`), on a few
//! background threads so a slow website never holds up the game.
//!
//! Every address a request connects to, redirects included, is looked up
//! here and refused when it is on a private network: this computer
//! (loopback), the local network, link-local addresses such as the cloud
//! metadata service, shared carrier space, multicast and other reserved
//! ranges. That keeps a game from reaching the machine hosting it (the
//! Hub's own servers too) or anything beside it. Requests to the Hub's own
//! site are refused as well. System proxies are not used, so the check
//! sees the real address.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use playlibre_engine::PlaySession;
use playlibre_script::web::{
    MAX_RESPONSE_BODY, REQUEST_TIMEOUT, WebAnswer, WebRequest, WebResponse, check_request, url_host,
};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// Requests fetched at once; the rest wait their turn.
const WORKERS: usize = 4;
/// Redirects followed before giving up.
const MAX_REDIRECTS: u32 = 5;

/// Whether `ip` is a public internet address a game may reach.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                    // "this network"
        || a == 10                              // private
        || a == 127                             // loopback
        || (a == 100 && (64..128).contains(&b)) // shared carrier space (and some cloud metadata)
        || (a == 169 && b == 254)               // link-local, cloud metadata
        || (a == 172 && (16..32).contains(&b))  // private
        || (a == 192 && b == 0 && c == 0)       // protocol assignments
        || (a == 192 && b == 0 && c == 2)       // documentation
        || (a == 192 && b == 88 && c == 99)     // 6to4 relay
        || (a == 192 && b == 168)               // private
        || (a == 198 && (b == 18 || b == 19))   // benchmarking
        || (a == 198 && b == 51 && c == 100)    // documentation
        || (a == 203 && b == 0 && c == 113)     // documentation
        || a >= 224) // multicast, reserved, broadcast
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    // Addresses that carry an IPv4 address are judged by it.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let s = ip.segments();
    // NAT64 (64:ff9b::/96 and the local 64:ff9b:1::/48).
    if s[0] == 0x64 && s[1] == 0xff9b {
        if s[2] != 0 {
            return false;
        }
        let v4 = Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
        return is_public_v4(v4);
    }
    // 6to4 (2002::/16) carries the IPv4 address next.
    if s[0] == 0x2002 {
        let v4 = Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8);
        return is_public_v4(v4);
    }
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || s[0] & 0xfe00 == 0xfc00   // unique local (private), including cloud metadata fd00:ec2::254
        || s[0] & 0xffc0 == 0xfe80   // link-local
        || s[0] & 0xffc0 == 0xfec0   // old site-local
        || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0) // discard
        || (s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0)) // IPv4-compatible
}

/// Whether `host` (a name) is the Hub's own site, which games may not call.
fn is_hub_host(host: &str, hub_hosts: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    hub_hosts.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// Looks names up as usual, then refuses the request if any address is
/// not public, so a name can't point at a private address (even if it
/// changes between two lookups: the checked addresses are the ones used).
#[derive(Debug)]
struct PublicOnly {
    inner: DefaultResolver,
    hub_hosts: Arc<Vec<String>>,
}

impl Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().unwrap_or_default();
        if is_hub_host(host, &self.hub_hosts) {
            return Err(ureq::Error::BadUri(format!(
                "{host} is PlayLibre's own site, which games can't call"
            )));
        }
        let found = self.inner.resolve(uri, config, timeout)?;
        if let Some(bad) = found.iter().find(|a| !is_public(a.ip())) {
            return Err(ureq::Error::BadUri(format!(
                "{host} leads to {}, a private address games can't reach",
                bad.ip()
            )));
        }
        Ok(found)
    }
}

fn agent(hub_hosts: Arc<Vec<String>>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .max_redirects(MAX_REDIRECTS)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .timeout_connect(Some(Duration::from_secs(10)))
        .max_response_header_size(64 * 1024)
        .user_agent("PlayLibre-GameServer")
        .build();
    ureq::Agent::with_parts(
        config,
        DefaultConnector::default(),
        PublicOnly { inner: DefaultResolver::default(), hub_hosts },
    )
}

fn plain_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::BadUri(why) => why,
        ureq::Error::Timeout(_) => "HttpError: Timedout".into(),
        ureq::Error::HostNotFound => "HttpError: DnsResolve".into(),
        ureq::Error::ConnectionFailed => "HttpError: ConnectFail".into(),
        ureq::Error::TooManyRedirects => "HttpError: TooManyRedirects".into(),
        ureq::Error::BodyExceedsLimit(_) => {
            format!("HttpError: the response was bigger than {} bytes", MAX_RESPONSE_BODY)
        }
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => format!("HttpError: SslConnectFail ({e})"),
        other => format!("HttpError: {other}"),
    }
}

/// Fetches one request.
pub fn fetch(agent: &ureq::Agent, request: &WebRequest) -> WebAnswer {
    check_request(request)?;
    // Plain IP addresses are checked by the resolver too; this gives a
    // clearer error before any connection is tried.
    if let Some((_, host)) = url_host(&request.url)
        && let Ok(ip) = host.parse::<IpAddr>()
        && !is_public(ip)
    {
        return Err(format!("{ip} is a private address games can't reach"));
    }
    let mut builder =
        ureq::http::Request::builder().method(request.method.as_str()).uri(request.url.as_str());
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let built = builder.body(request.body.clone()).map_err(|e| format!("HttpError: {e}"))?;
    let mut response = agent.run(built).map_err(plain_error)?;
    let status = response.status();
    let headers = response
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let body = if request.method == "HEAD" {
        Vec::new()
    } else {
        response.body_mut().with_config().limit(MAX_RESPONSE_BODY).read_to_vec().map_err(plain_error)?
    };
    Ok(WebResponse {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_owned(),
        headers,
        body,
    })
}

type Job = (u64, WebRequest);
/// Where jobs go in and answers come out.
type Workers = (Sender<Job>, Receiver<(u64, WebAnswer)>);

/// Fetches a session's web requests. The threads start with the first request.
pub struct WebRequests {
    hub_hosts: Arc<Vec<String>>,
    workers: Option<Workers>,
}

impl WebRequests {
    /// `hub_address` is the Hub's address: its site can't be called.
    pub fn new(hub_address: &str) -> Self {
        let mut hosts = vec!["playlibre.net".to_owned()];
        if let Some((_, host)) = url_host(hub_address)
            && host.parse::<IpAddr>().is_err()
        {
            let host = host.to_ascii_lowercase();
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        Self { hub_hosts: Arc::new(hosts), workers: None }
    }

    fn start(&self) -> Workers {
        let (jobs, inbox) = channel::<Job>();
        let (done, answers) = channel();
        let inbox = Arc::new(Mutex::new(inbox));
        let agent = agent(self.hub_hosts.clone());
        for n in 0..WORKERS {
            let (inbox, done, agent) = (inbox.clone(), done.clone(), agent.clone());
            let _ = std::thread::Builder::new().name(format!("web-requests-{n}")).spawn(move || {
                loop {
                    let job = inbox.lock().map(|r| r.recv());
                    let Ok(Ok((ticket, request))) = job else { return };
                    if done.send((ticket, fetch(&agent, &request))).is_err() {
                        return;
                    }
                }
            });
        }
        (jobs, answers)
    }

    /// Run every frame while hosting: hands scripts' requests to the
    /// threads and the answers back to the scripts.
    pub fn tick(&mut self, session: &PlaySession) {
        session.link_web();
        let requests = session.take_web_requests();
        if !requests.is_empty() && self.workers.is_none() {
            self.workers = Some(self.start());
        }
        let Some((jobs, answers)) = &self.workers else { return };
        for (ticket, request) in requests {
            if let Err(e) = jobs.send((ticket, request)) {
                session.answer_web(e.0.0, Err("HttpError: the web request threads stopped".into()));
            }
        }
        while let Ok((ticket, answer)) = answers.try_recv() {
            session.answer_web(ticket, answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn private_addresses_are_refused() {
        for s in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.100.100.200",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fd00:ec2::254",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "2002:c0a8:0101::1",
            "::127.0.0.1",
        ] {
            assert!(!is_public(ip(s)), "{s} should be refused");
        }
    }

    #[test]
    fn public_addresses_are_allowed() {
        for s in
            ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700:4700::1111", "64:ff9b::808:808"]
        {
            assert!(is_public(ip(s)), "{s} should be allowed");
        }
    }

    #[test]
    fn hub_site() {
        let hosts = vec!["playlibre.net".to_owned()];
        assert!(is_hub_host("playlibre.net", &hosts));
        assert!(is_hub_host("API.PlayLibre.net.", &hosts));
        assert!(!is_hub_host("notplaylibre.net", &hosts));
    }

    #[test]
    fn literal_private_addresses_fail_before_connecting() {
        let agent = agent(Arc::new(Vec::new()));
        for url in ["http://127.0.0.1:9/", "http://[::1]/", "http://169.254.169.254/latest/meta-data/"] {
            let r =
                WebRequest { method: "GET".into(), url: url.into(), headers: Vec::new(), body: Vec::new() };
            let e = fetch(&agent, &r).unwrap_err();
            assert!(e.contains("private"), "{url}: {e}");
        }
    }

    #[test]
    fn names_that_lead_to_private_addresses_are_refused() {
        // `localhost` is looked up like any name, then refused by address.
        let agent = agent(Arc::new(Vec::new()));
        let r = WebRequest {
            method: "GET".into(),
            url: "http://localhost:9/".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let e = fetch(&agent, &r).unwrap_err();
        assert!(e.contains("private"), "{e}");
    }
}
