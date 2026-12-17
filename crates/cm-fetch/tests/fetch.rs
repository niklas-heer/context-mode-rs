//! Fetching with address checks (IX-5). Everything runs against servers on 127.0.0.1.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cm_core::config::Config;
use cm_core::error::Code;
use cm_core::fetch::{Fetched, Fetcher as _};
use cm_core::{CancelToken, Error};
use cm_fetch::{HttpFetcher, Options, Resolve};
use flate2::Compression;
use flate2::write::GzEncoder;

/// Answers every connection with `answer(request head)` and keeps the request heads.
struct Server {
    address: SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn new(answer: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> Self {
        Self::raw(move |head, stream| {
            let _ = stream.write_all(&answer(head));
        })
    }

    fn raw(serve: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let serve = Arc::new(serve);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(mut stream), log, serve) = (stream, Arc::clone(&log), Arc::clone(&serve)) else {
                    return;
                };
                std::thread::spawn(move || {
                    let head = read_head(&mut stream);
                    log.lock().unwrap().push(head.clone());
                    serve(&head, &mut stream);
                });
            }
        });
        Self { address, seen }
    }

    fn port(&self) -> u16 {
        self.address.port()
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

fn read_head(stream: &mut impl Read) -> String {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn page(content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend(body);
    out
}

fn redirect(to: &str) -> Vec<u8> {
    format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n").into_bytes()
}

/// Names and the answers to the first, second, … lookup. The last answer repeats.
#[derive(Default)]
struct Names {
    answers: BTreeMap<&'static str, Vec<Vec<SocketAddr>>>,
    lookups: Mutex<Vec<String>>,
}

impl Names {
    fn with(mut self, name: &'static str, answers: &[&[&str]]) -> Self {
        let parse = |list: &&[&str]| list.iter().map(|a| a.parse().unwrap()).collect();
        self.answers.insert(name, answers.iter().map(parse).collect());
        self
    }
}

impl Resolve for Names {
    fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        let mut lookups = self.lookups.lock().unwrap();
        let earlier = lookups.iter().filter(|h| *h == host).count();
        lookups.push(host.to_owned());
        if let Ok(ip) = host.parse() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let answers = self.answers.get(host).ok_or(io::ErrorKind::NotFound)?;
        Ok(answers[earlier.min(answers.len() - 1)].clone())
    }
}

struct Setup {
    names: Arc<Names>,
    fetcher: HttpFetcher,
}

fn setup(names: Names, opened: &[&str], vars: &[(&str, &str)], change: impl FnOnce(&mut Options)) -> Setup {
    let mut config = Config::default();
    config.fetch.allow_private_hosts = opened.iter().map(|h| (*h).to_owned()).collect();
    let names = Arc::new(names);
    let mut options = Options {
        resolver: Arc::clone(&names) as Arc<dyn Resolve>,
        ..Options::default()
    };
    change(&mut options);
    let vars = vars
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Setup {
        names,
        fetcher: HttpFetcher::with_options(Arc::new(config), &vars, options),
    }
}

fn local() -> Setup {
    setup(Names::default(), &["127.0.0.1"], &[], |_| {})
}

impl Setup {
    fn get(&self, url: &str) -> Result<Fetched, Error> {
        self.fetcher.fetch(url, &|_| Ok(()), &CancelToken::new())
    }

    /// The message of a failed fetch, which must be one line with code `FETCH`.
    fn refused(&self, url: &str) -> String {
        let error = self.get(url).expect_err(url);
        assert_eq!(error.code, Code::Fetch, "{error}");
        assert_eq!(error.to_string().lines().count(), 1);
        error.to_string()
    }
}

#[test]
fn ix5_fetches_a_page() {
    let server = Server::new(|_| page("Text/HTML; charset=utf-8", b"<p>hi</p>"));
    let got = local().get(&server.url("/a%20b?q=1#part")).unwrap();
    assert_eq!(got.url, server.url("/a%20b?q=1"));
    assert_eq!(got.content_type, "text/html");
    assert_eq!(got.body, b"<p>hi</p>");
    let head = &server.seen()[0];
    assert!(head.starts_with("GET /a%20b?q=1 HTTP/1.1\r\n"), "{head}");
    assert!(
        head.contains(&format!("\r\nHost: {}\r\n", server.address)),
        "{head}"
    );
}

#[test]
fn ix5_private_addresses_are_refused_in_every_form() {
    let s = setup(Names::default(), &[], &[], |_| {});
    for (host, kind) in [
        ("127.0.0.1", "loopback"),
        ("127.9.9.9", "loopback"),
        ("2130706433", "loopback"),
        ("0x7f.1", "loopback"),
        ("0177.0.0.1", "loopback"),
        ("10.0.0.1", "private"),
        ("172.16.0.1", "private"),
        ("172.31.255.255", "private"),
        ("192.168.1.1", "private"),
        ("100.64.0.1", "carrier NAT"),
        ("100.127.0.1", "carrier NAT"),
        ("169.254.1.1", "link-local"),
        ("169.254.169.254", "cloud metadata"),
        ("168.63.129.16", "cloud metadata"),
        ("0.0.0.0", "unspecified"),
        ("224.0.0.1", "multicast"),
        ("255.255.255.255", "reserved"),
        ("240.0.0.1", "reserved"),
        ("192.0.2.1", "documentation"),
        ("198.51.100.7", "documentation"),
        ("203.0.113.9", "documentation"),
        ("198.18.0.1", "benchmark"),
        ("198.19.0.1", "benchmark"),
        ("[::]", "unspecified"),
        ("[::1]", "loopback"),
        ("[::ffff:127.0.0.1]", "loopback"),
        ("[::ffff:a00:1]", "private"),
        ("[::127.0.0.1]", "reserved"),
        ("[64:ff9b::10.0.0.1]", "private"),
        ("[64:ff9b:1::a00:1]", "reserved"),
        ("[2002:a00:1::]", "private"),
        ("[2002:7f00:1::1]", "loopback"),
        ("[2001:0:1::1]", "reserved"),
        ("[2001:2::1]", "benchmark"),
        ("[2001:db8::1]", "documentation"),
        ("[3fff::1]", "documentation"),
        ("[fc00::1]", "private"),
        ("[fd00:ec2::254]", "cloud metadata"),
        ("[fe80::1]", "link-local"),
        ("[fec0::1]", "private"),
        ("[ff02::1]", "multicast"),
        ("[4000::1]", "reserved"),
    ] {
        let message = s.refused(&format!("http://{host}/"));
        assert!(message.contains(&format!("({kind})")), "{host}: {message}");
        assert!(message.contains("allow_private_hosts"), "{message}");
    }
}

#[test]
fn ix5_public_addresses_pass_the_check() {
    // The proxy stands in for the internet. The check before it is the same as without one.
    let proxy = Server::new(|_| page("text/plain", b"outside"));
    let s = setup(Names::default(), &[], &[("HTTP_PROXY", &proxy.url(""))], |_| {});
    for host in [
        "1.1.1.1",
        "172.32.0.1",
        "100.128.0.1",
        "198.20.0.1",
        "[2606:4700::1]",
        "[64:ff9b::1.1.1.1]",
        "[2002:101:101::]",
    ] {
        assert_eq!(
            s.get(&format!("http://{host}/")).unwrap().body,
            b"outside",
            "{host}"
        );
    }
}

#[test]
fn ix5_every_address_of_a_name_must_be_public() {
    let names = Names::default()
        .with("mixed.test", &[&["1.1.1.1:80", "10.0.0.1:80"]])
        .with("empty.test", &[&[]]);
    let s = setup(names, &[], &[], |_| {});
    assert!(
        s.refused("http://mixed.test/")
            .contains("10.0.0.1 is not a public address (private)")
    );
    assert!(s.refused("http://empty.test/").contains("no address"));
    assert!(
        s.refused("http://unknown.test/")
            .contains("cannot fetch unknown.test: the name cannot be resolved")
    );
}

#[test]
fn ix5_the_checked_address_is_the_one_connected_to() {
    let server = Server::new(|_| page("text/plain", b"first"));
    let first = server.address.to_string();
    // A second lookup would lead elsewhere.
    let names = Names::default().with("pin.test", &[&[&first], &["127.0.0.1:1"]]);
    let s = setup(names, &["pin.test"], &[], |_| {});
    assert_eq!(s.get("http://pin.test/").unwrap().body, b"first");
    assert_eq!(*s.names.lookups.lock().unwrap(), ["pin.test"]);
    assert!(server.seen()[0].contains("\r\nHost: pin.test\r\n"));

    // Public first, private on the next hop: each hop is looked up and checked again.
    let server = Server::new(|_| redirect("http://rebind.test/next"));
    let here = server.address.to_string();
    let names = Names::default()
        .with("start.test", &[&[&here]])
        .with("rebind.test", &[&["127.0.0.1:80"]]);
    let s = setup(names, &["start.test"], &[], |_| {});
    let message = s.refused("http://start.test/?token=hunter2");
    assert!(
        message.contains("cannot fetch rebind.test: 127.0.0.1 is not a public address"),
        "{message}"
    );
    assert!(!message.contains("hunter2"));
}

#[test]
fn ix5_redirects_are_checked_at_every_hop() {
    let target = Server::new(|_| page("text/plain", b"secret"));
    let private = target.url("/");
    for (to, cause) in [
        (private.as_str(), "(loopback)"),
        ("http://169.254.169.254/latest/meta-data/", "(cloud metadata)"),
        ("http://[::ffff:127.0.0.1]/", "(loopback)"),
        ("file:///etc/passwd", "not `file`"),
        ("gopher://x/", "not `gopher`"),
        ("http://user:pa55@start.test/", "user name or password"),
        ("http://", "invalid URL"),
        ("", "without a Location"),
    ] {
        let location = to.to_owned();
        let server = Server::new(move |_| redirect(&location));
        let here = server.address.to_string();
        let s = setup(
            Names::default().with("start.test", &[&[&here]]),
            &["start.test"],
            &[],
            |_| {},
        );
        let message = s.refused("http://start.test/");
        assert!(message.contains(cause), "{to}: {message}");
        assert!(!message.contains("pa55"), "{message}");
    }
    assert_eq!(target.seen(), Vec::<String>::new());
}

/// A rule of the user against a host also holds when another host redirects there.
#[test]
fn ix5_the_caller_is_asked_about_every_hop() {
    let target = Server::new(|_| page("text/plain", b"secret"));
    let to = target.url("/hidden");
    let server = Server::new(move |_| redirect(&to));
    let asked = Mutex::new(Vec::new());
    let allow = |url: &str| {
        asked.lock().unwrap().push(url.to_owned());
        if url.contains("hidden") {
            return Err(Error::new(Code::Denied, "a rule denies it"));
        }
        Ok(())
    };
    let error = local()
        .fetcher
        .fetch(&server.url("/"), &allow, &CancelToken::new())
        .unwrap_err();
    assert_eq!(error.code, Code::Denied, "{error}");
    assert_eq!(*asked.lock().unwrap(), [server.url("/"), target.url("/hidden")]);
    assert_eq!(target.seen(), Vec::<String>::new());
}

#[test]
fn ix5_follows_ten_redirects_and_no_more() {
    let server = Server::new(|head| {
        let n: u32 = head.split(['/', ' ']).nth(2).unwrap().parse().unwrap();
        if n == 0 {
            page("text/plain", b"end")
        } else {
            redirect(&format!("{}", n - 1))
        }
    });
    let got = local().get(&server.url("/10")).unwrap();
    assert_eq!((got.url, got.body), (server.url("/0"), b"end".to_vec()));
    assert!(
        local()
            .refused(&server.url("/11"))
            .contains("more than 10 redirects")
    );
}

#[test]
fn ix5_only_http_without_credentials() {
    let s = local();
    for (url, cause) in [
        ("ftp://example.com/x?key=hunter2", "only http and https URLs"),
        ("file:///etc/passwd", "only http and https URLs"),
        ("http://user:hunter2@127.0.0.1/", "holds a user name or password"),
        ("http://user@127.0.0.1/", "holds a user name or password"),
        ("example.com/hunter2", "not valid"),
        ("http://", "not valid"),
    ] {
        let message = s.refused(url);
        assert!(message.contains(cause), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[test]
fn ix5_private_hosts_open_by_name_only() {
    let server = Server::new(|_| page("text/plain", b"wiki"));
    let here = server.address.to_string();
    let names = Names::default()
        .with("wiki.corp.test", &[&[&here]])
        .with("corp.test", &[&[&here]])
        .with("evilcorp.test", &[&[&here]]);
    let s = setup(names, &["*.Corp.test"], &[], |_| {});
    assert_eq!(s.get("http://WIKI.corp.test/").unwrap().body, b"wiki");
    s.refused("http://corp.test/");
    s.refused("http://evilcorp.test/");
    s.refused(&server.url("/"));
}

#[test]
fn ix5_errors_name_the_host_and_the_cause() {
    let server = Server::new(|_| b"HTTP/1.1 404 Nope\r\nContent-Length: 0\r\n\r\n".to_vec());
    assert_eq!(
        local().refused(&server.url("/x?key=hunter2")),
        "FETCH: cannot fetch 127.0.0.1: it answered 404 Not Found"
    );
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert!(
        local()
            .refused(&format!("http://{closed}/"))
            .contains("connection refused")
    );
    for (answer, cause) in [
        (&b""[..], "closed before the answer was complete"),
        (
            b"HTTP/1.1 200 OK\r\nContent-Le",
            "closed before the answer was complete",
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
            "closed before the answer was complete",
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab",
            "closed before the answer was complete",
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            "chunked body is malformed",
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            "contradict",
        ),
        (b"HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\nab", "not a number"),
        (
            b"HTTP/1.1 200 OK\r\nContent-Encoding: br\r\n\r\nab",
            "`br` is not supported",
        ),
        (b"SSH-2.0-OpenSSH\r\n\r\n", "not an HTTP response"),
    ] {
        let server = Server::new(move |_| answer.to_vec());
        let message = local().refused(&server.url("/"));
        assert!(message.contains(cause), "{message}");
    }
    let server = Server::raw(|_, stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n");
        while stream
            .write_all(b"X-Filler: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n")
            .is_ok()
        {}
    });
    assert!(local().refused(&server.url("/")).contains("larger than 64 KiB"));
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn ix5_body_framing_and_compression() {
    let gz = gzip(b"compressed text");
    let (a, b) = gz.split_at(9);
    let mut chunked =
        b"HTTP/1.1 103 Early Hints\r\nLink: </x>\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\
        Content-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n"
            .to_vec();
    for part in [a, b] {
        chunked.extend(format!("{:X};ext=1\r\n", part.len()).into_bytes());
        chunked.extend(part);
        chunked.extend(b"\r\n");
    }
    chunked.extend(b"0\r\nTrailer: x\r\n\r\n");
    let server = Server::new(move |_| chunked.clone());
    assert_eq!(local().get(&server.url("/")).unwrap().body, b"compressed text");

    // Without a length, the end of the connection ends the body.
    let server = Server::new(|_| b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nto the end".to_vec());
    assert_eq!(local().get(&server.url("/")).unwrap().body, b"to the end");

    let cut = gz[..gz.len() - 12].to_vec();
    let server = Server::new(move |_| {
        let mut out = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
            cut.len()
        )
        .into_bytes();
        out.extend(&cut);
        out
    });
    local().refused(&server.url("/"));

    // The connection ends in the head, in a chunk or before the last empty line.
    for part in [
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n",
    ] {
        let server = Server::new(move |_| part.as_bytes().to_vec());
        local().refused(&server.url("/"));
    }
}

#[test]
fn ix5_at_most_20_mb_after_decompression() {
    let bomb = gzip(&vec![b' '; 20_000_001]);
    assert!(bomb.len() < 200_000);
    let fits = gzip(&vec![b' '; 20_000_000]);
    let server = Server::new(move |head| {
        let body = if head.starts_with("GET /bomb") {
            &bomb
        } else {
            &fits
        };
        let mut out =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\n\r\n".to_vec();
        out.extend(body);
        out
    });
    assert!(
        local()
            .refused(&server.url("/bomb"))
            .contains("larger than 20 MB")
    );
    assert_eq!(local().get(&server.url("/fits")).unwrap().body.len(), 20_000_000);

    let server = Server::new(|_| b"HTTP/1.1 200 OK\r\nContent-Length: 20000001\r\n\r\n".to_vec());
    assert!(local().refused(&server.url("/")).contains("larger than 20 MB"));
    let endless = Server::raw(|_, stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
        while stream.write_all(&[b'x'; 8_192]).is_ok() {}
    });
    assert!(local().refused(&endless.url("/")).contains("larger than 20 MB"));
}

/// Sends one byte at a time and never ends.
fn drip(_: &str, stream: &mut TcpStream) {
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n");
    while stream.write_all(b"x").is_ok() {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn ix5_one_time_limit_covers_the_whole_fetch() {
    let s = setup(Names::default(), &["127.0.0.1"], &[], |o| {
        o.timeout = Duration::from_secs(1);
    });
    for server in [
        Server::raw(drip),
        Server::raw(|_, _| std::thread::sleep(Duration::from_secs(5))),
    ] {
        let start = Instant::now();
        assert!(s.refused(&server.url("/")).contains("not complete after 1 s"));
        assert!(start.elapsed() < Duration::from_millis(1_900));
    }
}

#[test]
fn ix5_a_cancel_ends_the_fetch_within_a_second() {
    struct Slow;
    impl Resolve for Slow {
        fn resolve(&self, _: &str, _: u16) -> io::Result<Vec<SocketAddr>> {
            std::thread::sleep(Duration::from_secs(5));
            Err(io::ErrorKind::NotFound.into())
        }
    }
    let server = Server::raw(drip);
    let slow_lookup = setup(Names::default(), &[], &[], |o| o.resolver = Arc::new(Slow));
    for (s, url) in [
        (local(), server.url("/")),
        (slow_lookup, "http://slow.test/".to_owned()),
    ] {
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            trigger.cancel();
        });
        let start = Instant::now();
        let error = s.fetcher.fetch(&url, &|_| Ok(()), &cancel).unwrap_err();
        assert_eq!(error.code, Code::Cancelled, "{error}");
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }
}

#[test]
fn ix5_text_arrives_as_utf8() {
    let latin = b"<meta charset='iso-8859-1'>caf\xe9";
    for (content_type, body, want_type, want) in [
        (
            "text/html; charset=\"ISO-8859-1\"",
            &b"caf\xe9"[..],
            "text/html",
            "café",
        ),
        ("text/html", latin, "text/html", "<meta charset='iso-8859-1'>café"),
        (
            "text/html",
            b"<meta http-equiv=content-type content='text/html; charset=shift_jis'>\x93\xfa",
            "text/html",
            "<meta http-equiv=content-type content='text/html; charset=shift_jis'>日",
        ),
        (
            "application/xml",
            b"<?xml version='1.0' encoding='windows-1252'?><a>\x80</a>",
            "application/xml",
            "<?xml version='1.0' encoding='windows-1252'?><a>€</a>",
        ),
        ("text/plain", "café".as_bytes(), "text/plain", "café"),
        (
            "text/plain; charset=nonsense",
            "café".as_bytes(),
            "text/plain",
            "café",
        ),
        ("text/plain", b"\xff\xfeh\0i\0", "text/plain", "hi"),
        ("application/json", b"\xef\xbb\xbf{}", "application/json", "{}"),
        ("text/plain", b"a\xffb", "text/plain", "a\u{fffd}b"),
        ("", b"<!DOCTYPE html><p>x", "text/html", "<!DOCTYPE html><p>x"),
        ("", b"plain", "text/plain", "plain"),
    ] {
        let server = Server::new(move |_| page(content_type, body));
        let got = local().get(&server.url("/")).unwrap();
        assert_eq!(
            (
                got.content_type.as_str(),
                String::from_utf8(got.body).unwrap().as_str()
            ),
            (want_type, want)
        );
    }
    // Other content is not touched.
    let server = Server::new(|_| page("image/png", b"\x89PNG\xff"));
    let got = local().get(&server.url("/")).unwrap();
    assert_eq!(
        (got.content_type.as_str(), got.body.as_slice()),
        ("image/png", &b"\x89PNG\xff"[..])
    );
}

#[test]
fn ix5_http_goes_through_the_proxy() {
    let proxy = Server::new(|_| page("text/plain", b"via proxy"));
    let with_login = format!("http://me:p%40ss@{}", proxy.address);
    let names = Names::default().with("public.test", &[&["1.1.1.1:80"]]);
    let s = setup(
        names,
        &[],
        &[("http_proxy", &with_login), ("HTTP_PROXY", "http://127.0.0.1:1")],
        |_| {},
    );
    assert_eq!(s.get("http://public.test/p?q=1").unwrap().body, b"via proxy");
    let head = &proxy.seen()[0];
    assert!(
        head.starts_with("GET http://public.test/p?q=1 HTTP/1.1\r\nHost: public.test\r\n"),
        "{head}"
    );
    // me:p@ss
    assert!(
        head.contains("\r\nProxy-Authorization: Basic bWU6cEBzcw==\r\n"),
        "{head}"
    );
    // The name does not resolve here, only at the proxy.
    assert_eq!(s.get("http://only-proxy.test/").unwrap().body, b"via proxy");
}

#[test]
fn ix5_private_targets_are_refused_behind_a_proxy_too() {
    let proxy = Server::new(|_| page("text/plain", b"leak"));
    let address = proxy.url("");
    let names = Names::default().with("inside.test", &[&["10.1.2.3:80"]]);
    let s = setup(names, &["opened"], &[("ALL_PROXY", &address)], |_| {});
    for url in [
        "http://10.0.0.1/",
        "http://169.254.169.254/",
        "https://[fd00::1]/",
        "http://inside.test/",
        "http://metadata.google.internal/",
        "http://printer.local/",
        "http://intranet/",
        "http://127.0.0.1/",
        "http://localhost/",
    ] {
        s.refused(url);
    }
    assert_eq!(proxy.seen(), Vec::<String>::new());
    assert_eq!(s.get("http://opened/").unwrap().body, b"leak");
}

#[test]
fn ix5_proxy_selection() {
    let proxy = Server::new(|_| page("text/plain", b"proxy"));
    let origin = Server::new(|_| page("text/plain", b"direct"));
    let here = origin.address.to_string();
    let p = proxy.url("");
    let port = origin.port();
    let url = format!("http://a.site.test:{port}/");
    let expect = |vars: &[(&str, &str)], want: &str| {
        let names = Names::default().with("a.site.test", &[&[&here]]);
        let s = setup(names, &["a.site.test"], vars, |_| {});
        assert_eq!(s.get(&url).unwrap().body, want.as_bytes(), "{vars:?}");
    };
    expect(&[], "direct");
    expect(&[("HTTP_PROXY", "")], "direct");
    expect(&[("HTTPS_PROXY", &p)], "direct");
    expect(&[("HTTP_PROXY", &p)], "proxy");
    expect(&[("HTTP_PROXY", &proxy.address.to_string())], "proxy");
    expect(&[("all_proxy", &p)], "proxy");
    // In a CGI process, HTTP_PROXY comes from the client.
    expect(&[("HTTP_PROXY", &p), ("REQUEST_METHOD", "GET")], "direct");
    expect(&[("http_proxy", &p), ("REQUEST_METHOD", "GET")], "proxy");
    for (list, want) in [
        ("*", "direct"),
        ("site.test", "direct"),
        (".site.test", "direct"),
        ("other.test, *.SITE.test", "direct"),
        ("ite.test", "proxy"),
        ("site.test:1", "proxy"),
        ("10.0.0.0/8", "proxy"),
        ("", "proxy"),
    ] {
        expect(&[("HTTP_PROXY", &p), ("NO_PROXY", list)], want);
    }
    expect(
        &[("HTTP_PROXY", &p), ("no_proxy", &format!("site.test:{port}"))],
        "direct",
    );

    let s = setup(
        Names::default().with("x.test", &[&["1.1.1.1:80"]]),
        &[],
        &[("ALL_PROXY", "socks5://me:hunter2@h")],
        |_| {},
    );
    let message = s.refused("http://x.test/");
    assert!(
        message.contains("ALL_PROXY is not an http:// or https:// proxy"),
        "{message}"
    );
    assert!(!message.contains("hunter2"));
}

#[test]
fn ix5_no_proxy_matches_addresses() {
    let proxy = Server::new(|_| page("text/plain", b"proxy"));
    let p = proxy.url("");
    // The system refuses a connection to the broadcast address, so nothing is sent and only the route is visible.
    for (list, direct) in [
        ("255.255.255.0/24", true),
        ("255.255.255.255", true),
        ("255.255.255.255:80", true),
        ("255.255.0.0/24", false),
        ("255.255.255.255:81", false),
        ("2", false),
        ("255.255.255.0/99", false),
    ] {
        let s = setup(
            Names::default(),
            &["255.255.255.255"],
            &[("HTTP_PROXY", &p), ("NO_PROXY", list)],
            |o| {
                o.timeout = Duration::from_millis(400);
            },
        );
        assert_eq!(s.get("http://255.255.255.255/").is_err(), direct, "{list}");
    }
}

/// A TLS server for `tls.test` that answers with `body`, and its certificate.
fn tls_server(body: &'static [u8]) -> (Server, Vec<u8>) {
    let made = rcgen::generate_simple_self_signed(vec!["tls.test".to_owned()]).unwrap();
    let cert = made.cert.der().clone();
    let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let connection = rustls::ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut stream = rustls::StreamOwned::new(connection, stream.unwrap());
            let head = read_head(&mut stream);
            log.lock().unwrap().push(head);
            let _ = stream.write_all(&page("text/plain", body));
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    });
    (Server { address, seen }, cert.to_vec())
}

#[test]
fn ix5_https_checks_the_certificate() {
    let (server, cert) = tls_server(b"safe");
    let here = server.address.to_string();
    let names = || {
        Names::default()
            .with("tls.test", &[&[&here]])
            .with("other.test", &[&[&here]])
    };
    let opened = &["tls.test", "other.test"];
    let s = setup(names(), opened, &[], |o| o.extra_roots = vec![cert.clone()]);
    assert_eq!(s.get("https://tls.test/").unwrap().body, b"safe");
    assert!(
        s.refused("https://other.test/")
            .contains("cannot fetch other.test: TLS failed")
    );
    let s = setup(names(), opened, &[], |_| {});
    assert!(s.refused("https://tls.test/").contains("TLS failed"));
}

#[test]
fn ix5_https_goes_through_a_proxy_tunnel() {
    let (server, cert) = tls_server(b"tunnelled");
    let origin = server.address;
    let proxy = Server::raw(move |head, client| {
        if !head.contains("Proxy-Authorization: Basic") {
            let _ = client.write_all(b"HTTP/1.1 407 Who\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let upstream = TcpStream::connect(origin).unwrap();
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .unwrap();
        let (mut from, mut to) = (client.try_clone().unwrap(), upstream.try_clone().unwrap());
        std::thread::spawn(move || io::copy(&mut from, &mut to));
        let _ = io::copy(&mut BufReader::new(upstream), client);
    });
    let route = format!("http://u:p@{}", proxy.address);
    let names = || Names::default().with("tls.test", &[&["1.1.1.1:443"]]);
    let s = setup(names(), &[], &[("HTTPS_PROXY", &route)], |o| {
        o.extra_roots = vec![cert.clone()];
    });
    assert_eq!(s.get("https://tls.test/x").unwrap().body, b"tunnelled");
    assert!(proxy.seen()[0].starts_with("CONNECT tls.test:443 HTTP/1.1\r\n"));
    // The login is for the proxy alone.
    assert!(
        !server.seen()[0].contains("Proxy-Authorization"),
        "{}",
        server.seen()[0]
    );

    let s = setup(names(), &[], &[("HTTPS_PROXY", &proxy.url(""))], |_| {});
    let message = s.refused("https://tls.test/x");
    assert!(
        message.contains("the proxy answered 407 Proxy Authentication Required"),
        "{message}"
    );
}

#[test]
fn ix5_works_for_content_the_server_sends_in_pieces() {
    let server = Server::raw(|_, stream| {
        for byte in page("text/plain", b"piece by piece") {
            stream.write_all(&[byte]).unwrap();
        }
        let _ = BufReader::new(stream).fill_buf();
    });
    assert_eq!(local().get(&server.url("/")).unwrap().body, b"piece by piece");
}
