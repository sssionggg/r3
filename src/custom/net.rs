#![forbid(unsafe_code)]

//! `fetch` for panels: one request to a site the user allowed, made off the main thread.
//!
//! No cookies and nothing of the user's goes along that the panel didn't put there itself. A
//! redirect is followed only to a site that is allowed too.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs as _};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use url::{Host, Url};

/// How many requests are under way at once, for all panels together.
const AT_ONCE: usize = 6;
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;
/// The most of an answer that is read.
pub const MAX_ANSWER: usize = 2 << 20;
const MAX_BODY: usize = 1 << 20;
const METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
/// The headers that say where a request goes and how long it is, which are r3's to write.
const OWN_HEADERS: [&str; 6] =
    ["host", "connection", "content-length", "transfer-encoding", "upgrade", "te"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    /// Where it came from, after redirects.
    pub url: String,
    /// By name in small letters.
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

/// Which sites a request may end up at.
#[derive(Clone, Debug, Default)]
pub struct Allowed {
    pub everything: bool,
    pub sites: BTreeSet<String>,
}

/// The part of an address the user is asked about: how it is reached, its name and its port.
fn site_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// [`site_of`] the address `url`.
pub fn site_in(url: &str) -> Option<String> {
    Url::parse(url).ok().filter(Url::has_host).map(|url| site_of(&url))
}

impl Request {
    pub fn new(
        url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<String>,
    ) -> Result<Request, String> {
        let url = Url::parse(url).map_err(|_| format!("\"{url}\" is not a whole web address"))?;
        if !matches!(url.scheme(), "https" | "http") || !url.has_host() {
            return Err(format!("\"{url}\" is not a web address"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("a name or password can't be part of the address".to_owned());
        }
        let method = method.to_ascii_uppercase();
        if !METHODS.contains(&method.as_str()) {
            return Err(format!("\"{method}\" is not one of {}", METHODS.join(", ")));
        }
        if let Some((name, _)) =
            headers.iter().find(|(name, _)| OWN_HEADERS.contains(&name.to_ascii_lowercase().as_str()))
        {
            return Err(format!("the header {name} can't be set"));
        }
        if body.as_ref().is_some_and(|body| body.len() > MAX_BODY) {
            return Err("a request can send at most 1 MB".to_owned());
        }
        if body.is_some() && matches!(method.as_str(), "GET" | "HEAD") {
            return Err(format!("a {method} request has no body"));
        }
        Ok(Request { url, method, headers, body })
    }

    pub fn site(&self) -> String {
        site_of(&self.url)
    }
}

/// Whether `url` is on this computer or its network, rather than out on the web, going by its
/// address alone.
fn is_nearby(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => is_local_name(name),
        Some(Host::Ipv4(ip)) => is_nearby_ip(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => is_nearby_ip(IpAddr::V6(ip)),
        None => false,
    }
}

/// Classifies `site` purely from its address, without making any DNS query before user consent.
pub fn whereabouts_of(site: &str) -> Whereabouts {
    let Ok(url) = Url::parse(site) else { return Whereabouts::Unknown };
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Whereabouts::Unknown;
    }
    if is_nearby(&url) {
        Whereabouts::Nearby
    } else {
        Whereabouts::OnTheWeb
    }
}

/// Names only a home, an office, a tailnet, or this computer gives out. One without a dot is one
/// of them.
fn is_local_name(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    !name.is_empty()
        && (!name.contains('.')
            || [".localhost", ".local", ".lan", ".internal", ".home.arpa", ".ts.net"]
                .iter()
                .any(|end| name.ends_with(end)))
}

fn is_nearby_ip(ip: IpAddr) -> bool {
    is_this_computer(ip)
        || match plain(ip) {
            // 100.64.0.0/10 covers CGNAT and VPN overlays such as Tailscale.
            IpAddr::V4(ip) => {
                ip.is_private()
                    || ip.is_broadcast()
                    || ip.is_multicast()
                    || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
            }
            IpAddr::V6(ip) => {
                let seg0 = ip.segments()[0];
                let is_site_local = (seg0 & 0xffc0) == 0xfec0;
                ip.is_unique_local() || ip.is_multicast() || is_site_local
            }
        }
}

/// An IPv4 address however it is written (IPv4-mapped `::ffff:a.b.c.d`, deprecated
/// IPv4-compatible `::a.b.c.d`, or NAT64 `64:ff9b::/96` & `64:ff9b:1::/48`).
fn plain(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            let segs = v6.segments();
            // Well-known NAT64 prefix 64:ff9b::/96 (RFC 6052) and local-use 64:ff9b:1::/48 (RFC 8215).
            if segs[0] == 0x0064
                && segs[1] == 0xff9b
                && ((segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0)
                    || segs[2] == 0x0001)
            {
                let octets = v6.octets();
                return IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                ));
            }
            // Deprecated IPv4-compatible ::a.b.c.d (excluding :: and ::1).
            if segs[0..6] == [0, 0, 0, 0, 0, 0] && !v6.is_unspecified() && !v6.is_loopback() {
                let octets = v6.octets();
                return IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                ));
            }
            ip
        }
        IpAddr::V4(_) => ip,
    }
}

/// Where a site is, for the user to know before they let a panel through to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whereabouts {
    Nearby,
    OnTheWeb,
    Unknown,
}

/// Refuses resolved addresses when a public-looking hostname resolves to this computer or the
/// user's private/local network (closing DNS rebinding against localhost, RFC 1918 LAN, and
/// Tailscale/CGNAT ranges).
fn validate_resolved_addrs(host: &str, found: &[SocketAddr]) -> std::io::Result<()> {
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let local = host.parse::<IpAddr>().is_ok() || is_local_name(&host);
    if !local && found.iter().any(|a| is_nearby_ip(a.ip())) {
        let why = if found.iter().any(|a| is_this_computer(a.ip())) {
            format!("{host} leads back to this computer")
        } else {
            format!("{host} leads to the user's own network")
        };
        return Err(std::io::Error::other(why));
    }
    Ok(())
}

/// Where a name leads. A public name that resolves to this computer or the user's private network
/// isn't followed: whoever owns the name could reach local or LAN services that way while the user
/// only approved a public website.
fn look_up(place: &str) -> std::io::Result<Vec<SocketAddr>> {
    let found: Vec<SocketAddr> = place.to_socket_addrs()?.collect();
    let host = place.rsplit_once(':').map_or(place, |(host, _)| host);
    validate_resolved_addrs(host, &found)?;
    Ok(found)
}

fn is_this_computer(ip: IpAddr) -> bool {
    match plain(ip) {
        IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.octets()[0] == 0
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unspecified() || ip.is_unicast_link_local(),
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(8))
        .timeout(TIMEOUT)
        .user_agent("r3")
        .resolver(look_up)
        .build()
}

/// Makes the request, and the ones it is redirected to.
fn run(agent: &ureq::Agent, mut request: Request, allowed: &Allowed) -> Result<Answer, String> {
    for _ in 0..=MAX_REDIRECTS {
        let mut call = agent.request_url(&request.method, &request.url);
        for (name, value) in &request.headers {
            call = call.set(name, value);
        }
        let answered = match &request.body {
            Some(body) => call.send_string(body),
            None => call.call(),
        };
        let answer = match answered {
            Ok(answer) | Err(ureq::Error::Status(_, answer)) => answer,
            Err(ureq::Error::Transport(why)) => {
                let what = why.message().map_or_else(|| why.kind().to_string(), str::to_owned);
                return Err(format!("{} can't be reached: {what}", request.site()));
            }
        };
        let status = answer.status();
        let next = matches!(status, 301 | 302 | 303 | 307 | 308)
            .then(|| answer.header("location"))
            .flatten()
            .and_then(|to| request.url.join(to).ok());
        let Some(next) = next else { return read(answer, &request) };
        let (from, to) = (request.site(), site_of(&next));
        if !matches!(next.scheme(), "http" | "https")
            || !next.has_host()
            || !next.username().is_empty()
            || next.password().is_some()
        {
            return Err(format!("{from} sends this on to {next}, which is not a web address"));
        }
        if from != to {
            // What is on the user's own network is for the panel to ask for, not for a website.
            if is_nearby(&next) && !is_nearby(&request.url) {
                return Err(format!("{from} sends this on to {next}, which is on the user's own network"));
            }
            if !allowed.everything && !allowed.sites.contains(&to) {
                return Err(format!(
                    "{from} sends this on to {next}. Fetch that address itself, so that the user \
                     is asked about it"
                ));
            }
            if matches!(status, 307 | 308) && request.body.is_some() {
                return Err(format!(
                    "{from} redirects a request body to {next}; fetch that address itself instead"
                ));
            }
            // A key can go by any name, and what is for one site is none of another's business.
            request.headers.retain(|(name, _)| {
                ["accept", "accept-language", "content-type"]
                    .contains(&name.to_ascii_lowercase().as_str())
            });
        }
        if !matches!(status, 307 | 308) && request.method != "HEAD" {
            request.method = "GET".to_owned();
            request.body = None;
            request.headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        }
        request.url = next;
    }
    Err(format!("{} keeps sending this on", request.site()))
}

fn read(answer: ureq::Response, request: &Request) -> Result<Answer, String> {
    let status = answer.status();
    let headers = answer
        .headers_names()
        .into_iter()
        // Nothing keeps cookies here, so they would only be something to leak.
        .filter(|name| name != "set-cookie")
        .filter_map(|name| Some((name.clone(), answer.header(&name)?.to_owned())))
        .collect();
    let mut bytes = Vec::new();
    answer
        .into_reader()
        .take(MAX_ANSWER as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| format!("{} stopped answering: {why}", request.site()))?;
    if bytes.len() > MAX_ANSWER {
        return Err(format!("{} answered with more than 2 MB", request.site()));
    }
    let body = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Ok(Answer { status, url: request.url.to_string(), headers, body })
}

/// Whoever is told what a site said.
pub trait Asker: Send {
    /// Whether they still want to know.
    fn waits(&self) -> bool;
    fn answer(self: Box<Self>, answer: Result<Answer, String>);
}

/// One request on its way, and who waits for it.
pub struct Job {
    pub request: Request,
    pub allowed: Allowed,
    pub asker: Box<dyn Asker>,
}

/// The threads that make requests. There are none until the first request.
#[derive(Default)]
pub struct Net {
    jobs: Option<Sender<Job>>,
}

impl Net {
    pub fn send(&mut self, job: Job) {
        let jobs = self.jobs.get_or_insert_with(|| {
            let (tx, rx) = channel::<Job>();
            let rx = Arc::new(Mutex::new(rx));
            let agent = agent();
            for n in 0..AT_ONCE {
                let (rx, agent) = (Arc::clone(&rx), agent.clone());
                let spawned =
                    std::thread::Builder::new().name(format!("r3-panel-net-{n}")).spawn(move || {
                        loop {
                            let next = rx.lock().ok().and_then(|rx| rx.recv().ok());
                            let Some(job) = next else { return };
                            if job.asker.waits() {
                                job.asker.answer(run(&agent, job.request, &job.allowed));
                            }
                        }
                    });
                if let Err(why) = spawned {
                    eprintln!("[r3] no thread for the requests of panels: {why}");
                }
            }
            tx
        });
        if let Err(back) = jobs.send(job) {
            back.0.asker.answer(Err("r3 can't make requests right now".to_owned()));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc::Receiver;

    /// A web server on this computer that gives `answer` for each path, and what it was sent.
    pub fn serve(
        answer: impl Fn(&str) -> (u16, String, String) + Send + 'static,
    ) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut lines = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if lines.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                lines.read_exact(&mut body).unwrap();
                let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
                if tx.send(format!("{head}\r\n{}", String::from_utf8_lossy(&body))).is_err() {
                    return;
                }
                let (status, headers, body) = answer(&path);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                    body.len()
                );
            }
        });
        (site, rx)
    }

    fn get(url: &str) -> Request {
        Request::new(url, "get", Vec::new(), None).unwrap()
    }

    fn only(sites: &[&str]) -> Allowed {
        Allowed { everything: false, sites: sites.iter().map(|s| (*s).to_owned()).collect() }
    }

    #[test]
    fn a_request_says_what_the_panel_said_and_no_more() {
        let (site, sent) = serve(|_| (201, "X-Id: 7\r\nSet-Cookie: a=b\r\n".into(), "{\"ok\":1}".into()));
        let headers = vec![
            ("Authorization".to_owned(), "Bearer k".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ];
        let request =
            Request::new(&format!("{site}/a?b=1"), "post", headers, Some("{}".to_owned())).unwrap();
        assert_eq!(request.site(), site);
        let answer = run(&agent(), request, &only(&[&site])).unwrap();
        assert_eq!((answer.status, answer.body.as_str()), (201, "{\"ok\":1}"));
        assert_eq!(answer.headers.get("x-id").map(String::as_str), Some("7"));
        assert!(!answer.headers.contains_key("set-cookie"));
        let sent = sent.recv().unwrap();
        assert!(sent.starts_with("POST /a?b=1 ") && sent.ends_with("\r\n{}"), "{sent}");
        assert!(sent.contains("Authorization: Bearer k") && sent.contains("User-Agent: r3\r\n"));
        assert!(!sent.to_ascii_lowercase().contains("cookie"));
    }

    #[test]
    fn a_failure_is_an_answer_too() {
        let (site, _sent) = serve(|_| (404, String::new(), "nothing here".into()));
        let answer = run(&agent(), get(&site), &only(&[&site])).unwrap();
        assert_eq!((answer.status, answer.body.as_str()), (404, "nothing here"));
    }

    #[test]
    fn a_redirect_goes_only_where_the_user_said_yes() {
        let (other, got) = serve(|_| (200, String::new(), "there".into()));
        let to = other.clone();
        let (site, _sent) = serve(move |path| match path {
            "/away" => (302, format!("Location: {to}/x\r\n"), String::new()),
            "/loop" => (302, "Location: /loop\r\n".into(), String::new()),
            "/home" => (301, "Location: /end\r\n".into(), String::new()),
            _ => (200, String::new(), "here".into()),
        });
        let go = |path: &str, allowed: &Allowed| {
            let headers = vec![
                ("X-Api-Key".to_owned(), "secret".to_owned()),
                ("Accept".to_owned(), "text/plain".to_owned()),
            ];
            let request = Request::new(&format!("{site}{path}"), "GET", headers, None).unwrap();
            run(&agent(), request, allowed)
        };
        let here = only(&[&site]);
        assert_eq!(go("/home", &here).unwrap().body, "here");
        assert!(go("/loop", &here).unwrap_err().contains("keeps sending"));
        let refused = go("/away", &here).unwrap_err();
        assert!(refused.contains(&format!("{other}/x")), "{refused}");
        assert!(got.try_recv().is_err(), "it was never contacted");
        assert_eq!(go("/away", &only(&[&site, &other])).unwrap().body, "there");
        let got = got.recv().unwrap();
        assert!(!got.contains("secret") && got.contains("text/plain"), "{got}");
        assert_eq!(go("/away", &Allowed { everything: true, ..here }).unwrap().body, "there");
    }

    #[test]
    fn a_website_cant_send_a_panel_into_the_users_network() {
        let (inside, got) = serve(|_| (200, String::new(), "the router".into()));
        let to = inside.clone();
        let (site, _sent) = serve(move |path| match path {
            "/in" => (302, format!("Location: {to}/admin\r\n"), String::new()),
            _ => (200, String::new(), "here".into()),
        });
        // A name out on the web, which only this test knows to be here.
        let at: SocketAddr = site.trim_start_matches("http://").parse().unwrap();
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .resolver(move |_: &str| Ok(vec![at]))
            .build();
        let web = format!("http://web.example:{}", at.port());
        let everything = Allowed { everything: true, ..only(&[&web, &inside]) };
        assert_eq!(run(&agent, get(&web), &everything).unwrap().body, "here");
        let refused = run(&agent, get(&format!("{web}/in")), &everything).unwrap_err();
        assert!(refused.contains("the user's own network"), "{refused}");
        assert!(got.try_recv().is_err(), "it was never contacted, even with full access");
    }

    #[test]
    fn too_much_is_refused() {
        let (site, _sent) = serve(|_| (200, String::new(), "x".repeat(MAX_ANSWER + 1)));
        assert!(run(&agent(), get(&site), &only(&[&site])).unwrap_err().contains("2 MB"));
    }

    #[test]
    fn a_request_is_checked_before_anyone_is_asked() {
        let bad = |url: &str, method: &str, header: &str, body: Option<&str>| {
            let headers = vec![(header.to_owned(), "x".to_owned())];
            Request::new(url, method, headers, body.map(str::to_owned)).unwrap_err()
        };
        assert!(bad("/a", "GET", "a", None).contains("whole web address"));
        assert!(bad("file:///etc/passwd", "GET", "a", None).contains("not a web address"));
        assert!(bad("https://good.com@evil.com/", "GET", "a", None).contains("name or password"));
        assert!(bad("https://a.b", "TRACE", "a", None).contains("TRACE"));
        assert!(bad("https://a.b", "GET", "Host", None).contains("Host"));
        assert!(bad("https://a.b", "GET", "a", Some("x")).contains("no body"));
        // The same site however it is written, and another one on another port.
        assert_eq!(get("https://A.b:443/x").site(), "https://a.b");
        assert_eq!(get("https://a.b:8443/x").site(), "https://a.b:8443");
        assert_eq!(get("http://a.b/x").site(), "http://a.b");
    }

    #[test]
    fn a_public_name_doesnt_lead_to_this_computer_or_private_network() {
        assert!(look_up("127.0.0.1:80").is_ok() && look_up("localhost:80").is_ok());
        for ip in ["127.0.0.1", "169.254.169.254", "0.0.0.0", "0.1.2.3", "::1", "fe80::1", "::ffff:127.0.0.1"] {
            assert!(is_this_computer(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["10.0.0.1", "192.168.1.1", "93.184.216.34", "2606:4700::1111"] {
            assert!(!is_this_computer(ip.parse().unwrap()), "{ip}");
        }
        let addr = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 443);
        for blocked in [
            "127.0.0.1",
            "169.254.169.254",
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "100.101.102.103",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:192.168.1.4",
            "::ffff:100.64.0.1",
        ] {
            assert!(
                validate_resolved_addrs("rebind.example", &[addr(blocked)]).is_err(),
                "public host should not resolve to {blocked}"
            );
        }
        // Mixed public + private answers must also be rejected.
        assert!(
            validate_resolved_addrs(
                "rebind.example",
                &[addr("93.184.216.34"), addr("192.168.1.1")]
            )
            .is_err()
        );
        // Public hosts resolving to public IPs are allowed.
        assert!(validate_resolved_addrs("api.example", &[addr("93.184.216.34")]).is_ok());
        assert!(validate_resolved_addrs("api.example", &[addr("2606:4700::1111")]).is_ok());
        // Local hostnames and explicit IP literals may resolve to local/private networks.
        for local_host in [
            "localhost",
            "nas",
            "router.local",
            "node.tailnet.ts.net",
            "wiki.internal",
            "192.168.1.4",
            "100.101.102.103",
            "[::1]",
        ] {
            assert!(
                validate_resolved_addrs(local_host, &[addr("192.168.1.4")]).is_ok(),
                "{local_host}"
            );
        }
    }

    struct Test(bool, Sender<Result<Answer, String>>);

    impl Asker for Test {
        fn waits(&self) -> bool {
            self.0
        }

        fn answer(self: Box<Self>, answer: Result<Answer, String>) {
            self.1.send(answer).unwrap();
        }
    }

    #[test]
    fn what_is_nearby_is_told_from_the_web_without_dns() {
        for site in [
            "http://localhost:3000",
            "http://localhost./",
            "http://127.0.0.1:80",
            "http://192.168.1.4",
            "http://100.101.102.103",
            "http://nas",
            "http://nas.local",
            "http://nas.local.",
            "http://NAS.Local./",
            "https://studio.tailnet.ts.net",
            "http://node.ts.net./",
            "http://[::1]:8080",
            "http://[fd00::1]",
            "http://[::ffff:192.168.1.4]",
            "http://[::ffff:100.64.0.1]",
        ] {
            assert_eq!(whereabouts_of(site), Whereabouts::Nearby, "{site}");
        }
        for site in [
            "https://api.weather.gov",
            "https://localhost.example.com",
            "https://wiki.corp.example",
            "http://93.184.216.34",
            "http://100.128.0.1",
            "http://[::ffff:93.184.216.34]",
        ] {
            assert_eq!(whereabouts_of(site), Whereabouts::OnTheWeb, "{site}");
        }
        for invalid in ["not a url", "file:///etc/passwd", "mailto:user@example.com"] {
            assert_eq!(whereabouts_of(invalid), Whereabouts::Unknown, "{invalid}");
        }
    }

    #[test]
    fn requests_are_made_elsewhere_unless_nobody_waits() {
        let (site, sent) = serve(|_| (200, String::new(), "ok".into()));
        let mut net = Net::default();
        let (tx, rx) = channel();
        for wanted in [false, true] {
            net.send(Job {
                request: get(&format!("{site}/{wanted}")),
                allowed: only(&[&site]),
                asker: Box::new(Test(wanted, tx.clone())),
            });
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().body, "ok");
        assert!(sent.recv().unwrap().starts_with("GET /true "));
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn nat64_ipv4_compatible_and_site_local_ipv6_are_blocked_for_public_hosts() {
        let addr = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 443);
        for blocked in [
            "64:ff9b::127.0.0.1",
            "64:ff9b::192.168.1.1",
            "64:ff9b::10.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::10.0.0.1",
            "::127.0.0.1",
            "::10.0.0.1",
            "fec0::1",
        ] {
            assert!(
                validate_resolved_addrs("public.example", &[addr(blocked)]).is_err(),
                "public host must not resolve to {blocked}"
            );
            assert_eq!(
                whereabouts_of(&format!("https://[{blocked}]/")),
                Whereabouts::Nearby,
                "literal [{blocked}] must classify as Nearby"
            );
        }
        // NAT64 pointing at a public IPv4 address is not private.
        assert!(validate_resolved_addrs("public.example", &[addr("64:ff9b::93.184.216.34")]).is_ok());
    }

    #[test]
    fn cross_origin_307_and_308_redirects_with_body_are_rejected() {
        let (target, got) = serve(|_| (200, String::new(), "leaked".into()));
        let to = target.clone();
        let (origin, _sent) = serve(move |path| match path {
            "/r307" => (307, format!("Location: {to}/capture\r\n"), String::new()),
            "/r308" => (308, format!("Location: {to}/capture\r\n"), String::new()),
            _ => (200, String::new(), "ok".into()),
        });
        let allowed = only(&[&origin, &target]);
        for path in ["/r307", "/r308"] {
            let req = Request::new(
                &format!("{origin}{path}"),
                "POST",
                Vec::new(),
                Some("sensitive-body".to_owned()),
            )
            .unwrap();
            let err = run(&agent(), req, &allowed).unwrap_err();
            assert!(
                err.contains("redirects a request body to"),
                "expected cross-origin body redirect block, got: {err}"
            );
        }
        assert!(
            got.try_recv().is_err(),
            "target must never receive redirected POST body"
        );
    }
}
