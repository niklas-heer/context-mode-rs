//! The fetch loop: check a hop, connect to the checked address, follow the redirect by hand (IX-5).

use std::collections::BTreeMap;
use std::io::{self, BufReader};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cm_core::config::Config;
use cm_core::error::Code;
use cm_core::fetch::{Fetched, Fetcher};
use cm_core::{CancelToken, Error, Result};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use url::{Position, Url};

use crate::address;
use crate::charset;
use crate::http::{self, Head, Stream};
use crate::net::{Halt, Limits, Resolve, SystemResolver};
use crate::proxy::{Proxies, Proxy, bare_host, is_or_below};

const REDIRECTS_MAX: usize = 10;
const BODY_MAX: usize = 20_000_000;
const TIMEOUT: Duration = Duration::from_secs(30);
/// Behind a proxy, local name resolution often does not work at all and may hang.
const PROXIED_LOOKUP: Duration = Duration::from_secs(3);
const USER_AGENT: &str = concat!("context-mode-rs/", env!("CARGO_PKG_VERSION"));
const ACCEPT: &str = "text/markdown, text/html, application/json;q=0.9, text/plain;q=0.9, */*;q=0.5";

/// Seams for tests. The defaults are what the program uses.
#[derive(Clone)]
pub struct Options {
    pub resolver: Arc<dyn Resolve>,
    /// Limit for the whole fetch, with all redirects.
    pub timeout: Duration,
    /// DER certificates to trust next to those of the operating system.
    pub extra_roots: Vec<Vec<u8>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            resolver: Arc::new(SystemResolver),
            timeout: TIMEOUT,
            extra_roots: Vec::new(),
        }
    }
}

/// Fetches over HTTP/1.1 and TLS.
///
/// Every hop, the first one included, must be `http` or `https`, carry no user name or password, and lead only to
/// public addresses. A name is refused when **any** of its addresses is not public: a mix of public and private
/// addresses is a rebinding attempt or a mistake, and picking the public ones would hide both. The connection goes
/// to the addresses that were checked, and the name is not looked up again. A host in `fetch.allow_private_hosts`
/// skips the address check, and nothing else.
///
/// Behind a proxy the proxy looks the name up, so the address it connects to is out of our hands. We still refuse
/// literal addresses and names that resolve to a non-public address here. When the name does not resolve here, which
/// is normal in networks that only reach the outside through the proxy, names for internal use (`localhost`,
/// `.internal`, `.local`, names without a dot) are refused and others are passed on. A name that only the proxy
/// resolves to a private address is therefore not caught.
pub struct HttpFetcher {
    config: Arc<Config>,
    proxies: Proxies,
    options: Options,
    tls: OnceLock<std::result::Result<Arc<ClientConfig>, String>>,
}

/// What a hop led to.
enum Hop {
    Page { head: Head, body: Vec<u8> },
    Redirect(String),
}

/// A failed hop, before it has the host name.
enum Failure {
    Io(io::Error),
    Cause(String),
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<String> for Failure {
    fn from(cause: String) -> Self {
        Self::Cause(cause)
    }
}

impl HttpFetcher {
    /// Reads the proxy variables from `vars` once.
    pub fn new(config: Arc<Config>, vars: &BTreeMap<String, String>) -> Self {
        Self::with_options(config, vars, Options::default())
    }

    pub fn with_options(config: Arc<Config>, vars: &BTreeMap<String, String>, options: Options) -> Self {
        Self {
            config,
            proxies: Proxies::from_vars(vars),
            options,
            tls: OnceLock::new(),
        }
    }

    fn hop(&self, url: &Url, host: &str, limits: &Limits) -> std::result::Result<Hop, Failure> {
        let port = url
            .port_or_known_default()
            .ok_or_else(|| "the URL has no port".to_owned())?;
        let proxy = self.proxies.select(url).map_err(|variable| {
            format!("{variable} is not an http:// or https:// proxy URL. Fix or unset it")
        })?;
        let opened = self.is_opened(host);
        let secure = url.scheme() == "https";
        let mut lines = vec![
            format!("Host: {}", authority(url)),
            format!("User-Agent: {USER_AGENT}"),
            format!("Accept: {ACCEPT}"),
            "Accept-Encoding: gzip".to_owned(),
            "Connection: close".to_owned(),
        ];
        let mut target = &url[Position::BeforePath..Position::AfterQuery];
        let stream: Box<dyn Stream> = if let Some(proxy) = proxy {
            if !opened {
                self.check_before_proxy(host, port, limits)?;
            }
            let to_proxy = self.dial_proxy(proxy, limits)?;
            if secure {
                self.start_tls(tunnel(to_proxy, proxy, host, port)?, host)?
            } else {
                target = &url[..Position::AfterQuery];
                lines.extend(
                    proxy
                        .authorization
                        .iter()
                        .map(|v| format!("Proxy-Authorization: {v}")),
                );
                to_proxy
            }
        } else {
            let addresses = limits
                .resolve(&self.options.resolver, host, port)
                .map_err(unresolved)?;
            if !opened {
                check_addresses(&addresses)?;
            }
            let socket = Box::new(limits.connect(addresses)?);
            if secure {
                self.start_tls(socket, host)?
            } else {
                socket
            }
        };

        let mut reader = BufReader::new(stream);
        http::send(reader.get_mut(), &format!("GET {target} HTTP/1.1"), &lines)?;
        let head = http::read_head(&mut reader)?;
        if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
            let location = head.text("location").filter(|l| !l.is_empty());
            return Ok(Hop::Redirect(location.ok_or_else(|| {
                format!("it answered {} without a Location", head.status)
            })?));
        }
        if !(200..300).contains(&head.status) {
            return Err(Failure::Cause(format!(
                "it answered {}",
                status_text(head.status)
            )));
        }
        let body = http::read_body(reader, &head, BODY_MAX)?;
        Ok(Hop::Page { head, body })
    }

    /// Whether the user's config opens this host by name.
    fn is_opened(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.');
        self.config.fetch.allow_private_hosts.iter().any(|entry| {
            let entry = entry.trim().trim_matches(['[', ']']).to_ascii_lowercase();
            match entry.strip_prefix("*.") {
                Some(domain) => host != domain && is_or_below(host, domain),
                None => host == entry,
            }
        })
    }

    fn check_before_proxy(&self, host: &str, port: u16, limits: &Limits) -> std::result::Result<(), Failure> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(check_addresses(&[SocketAddr::new(ip, port)])?);
        }
        let lookup = limits.within(PROXIED_LOOKUP);
        match lookup.resolve(&self.options.resolver, host, port) {
            Ok(addresses) => Ok(check_addresses(&addresses)?),
            Err(_) if is_internal_name(host) => Err(Failure::Cause(format!(
                "this is a name for internal use. {}",
                opening_hint()
            ))),
            Err(_) => Ok(()),
        }
    }

    /// The user chose the proxy, so its own address is not checked.
    fn dial_proxy(&self, proxy: &Proxy, limits: &Limits) -> std::result::Result<Box<dyn Stream>, Failure> {
        let socket = limits
            .resolve(&self.options.resolver, &proxy.host, proxy.port)
            .and_then(|addresses| limits.connect(addresses))
            .map_err(|e| format!("the proxy cannot be reached ({})", io_cause(&e)))?;
        if proxy.tls {
            self.start_tls(Box::new(socket), &proxy.host)
        } else {
            Ok(Box::new(socket))
        }
    }

    fn start_tls(
        &self,
        stream: Box<dyn Stream>,
        host: &str,
    ) -> std::result::Result<Box<dyn Stream>, Failure> {
        let config = self
            .tls
            .get_or_init(|| client_config(&self.options.extra_roots))
            .clone()?;
        let name = ServerName::try_from(host.trim_end_matches('.').to_owned())
            .map_err(|_| "the host name is not valid for TLS".to_owned())?;
        let connection = ClientConnection::new(config, name).map_err(|e| format!("TLS failed ({e})"))?;
        Ok(Box::new(StreamOwned::new(connection, stream)))
    }
}

impl Fetcher for HttpFetcher {
    /// Text bodies are returned as UTF-8, whatever character set the page used.
    fn fetch(&self, url: &str, allow: &dyn Fn(&str) -> Result<()>, cancel: &CancelToken) -> Result<Fetched> {
        let limits = Limits {
            cancel: cancel.clone(),
            deadline: Instant::now() + self.options.timeout,
        };
        let mut url = Url::parse(url.trim()).map_err(|_| {
            refuse("cannot fetch: the URL is not valid. Give a complete http:// or https:// URL")
        })?;
        for _ in 0..=REDIRECTS_MAX {
            let host = check_url(&url)?;
            allow(url.as_str())?;
            match self.hop(&url, &host, &limits) {
                Ok(Hop::Page { head, body }) => {
                    let (content_type, body) = charset::normalize(head.text("content-type").as_deref(), body);
                    return Ok(Fetched {
                        url: url[..Position::AfterQuery].to_owned(),
                        content_type,
                        body,
                    });
                }
                Ok(Hop::Redirect(location)) => {
                    url = url.join(&location).map_err(|_| {
                        refuse(format!("cannot fetch {host}: it redirects to an invalid URL"))
                    })?;
                }
                Err(failure) => return Err(self.explain(&host, &failure, &limits)),
            }
        }
        Err(refuse(format!(
            "cannot fetch: more than {REDIRECTS_MAX} redirects"
        )))
    }
}

impl HttpFetcher {
    fn explain(&self, host: &str, failure: &Failure, limits: &Limits) -> Error {
        match limits.check() {
            Err(Halt::Cancelled) => {
                return Error::new(Code::Cancelled, format!("the fetch of {host} was cancelled"));
            }
            Err(Halt::Late) => {
                let seconds = self.options.timeout.as_secs();
                return refuse(format!("cannot fetch {host}: not complete after {seconds} s"));
            }
            Ok(()) => {}
        }
        let cause = match failure {
            Failure::Io(e) => io_cause(e),
            Failure::Cause(cause) => cause.clone(),
        };
        refuse(format!("cannot fetch {host}: {cause}"))
    }
}

fn refuse(message: impl AsRef<str>) -> Error {
    Error::new(Code::Fetch, message)
}

/// The host, when the URL itself is acceptable. Messages never repeat the URL, because it may hold a secret.
fn check_url(url: &Url) -> Result<String> {
    if !matches!(url.scheme(), "http" | "https") {
        let scheme = cm_core::text::prefix(url.scheme(), 32);
        return Err(refuse(format!(
            "cannot fetch: only http and https URLs are allowed, not `{scheme}`"
        )));
    }
    let host = bare_host(url).ok_or_else(|| refuse("cannot fetch: the URL has no host"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse(format!(
            "cannot fetch {host}: the URL holds a user name or password. Remove it"
        )));
    }
    Ok(host)
}

fn check_addresses(addresses: &[SocketAddr]) -> std::result::Result<(), String> {
    if addresses.is_empty() {
        return Err("the name has no address".to_owned());
    }
    let refused = addresses
        .iter()
        .find_map(|a| address::refusal(a.ip()).map(|kind| (a.ip(), kind)));
    match refused {
        Some((ip, kind)) => Err(format!(
            "{ip} is not a public address ({kind}). {}",
            opening_hint()
        )),
        None => Ok(()),
    }
}

const fn opening_hint() -> &'static str {
    "The user can add the host to fetch.allow_private_hosts in config.toml"
}

/// Names that never belong to a public host.
fn is_internal_name(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    !host.contains('.')
        || ["localhost", "internal", "local", "home.arpa"]
            .iter()
            .any(|domain| is_or_below(host, domain))
}

fn authority(url: &Url) -> &str {
    &url[Position::BeforeHost..Position::AfterPort]
}

/// Asks an HTTP proxy for a connection to the target.
fn tunnel(
    stream: Box<dyn Stream>,
    proxy: &Proxy,
    host: &str,
    port: u16,
) -> std::result::Result<Box<dyn Stream>, Failure> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut lines = vec![format!("Host: {target}"), format!("User-Agent: {USER_AGENT}")];
    lines.extend(
        proxy
            .authorization
            .iter()
            .map(|v| format!("Proxy-Authorization: {v}")),
    );
    let mut reader = BufReader::new(stream);
    http::send(reader.get_mut(), &format!("CONNECT {target} HTTP/1.1"), &lines)?;
    let head = http::read_head(&mut reader)?;
    if !(200..300).contains(&head.status) {
        return Err(Failure::Cause(format!(
            "the proxy answered {}",
            status_text(head.status)
        )));
    }
    if !reader.buffer().is_empty() {
        return Err(Failure::Cause(
            "the proxy sent data before the TLS handshake".to_owned(),
        ));
    }
    Ok(reader.into_inner())
}

fn client_config(extra_roots: &[Vec<u8>]) -> std::result::Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs().certs;
    let extra = extra_roots.iter().map(|der| CertificateDer::from(der.clone()));
    roots.add_parsable_certificates(native.into_iter().chain(extra));
    if roots.is_empty() {
        return Err("no trusted certificates were found. Install the ca-certificates package".to_owned());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS failed ({e})"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn unresolved(e: io::Error) -> Failure {
    match e.kind() {
        // Out of threads or file descriptors, not a missing name.
        io::ErrorKind::WouldBlock | io::ErrorKind::OutOfMemory => Failure::Io(e),
        _ => Failure::Cause("the name cannot be resolved".to_owned()),
    }
}

fn io_cause(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => "connection refused".to_owned(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionAborted => {
            "the connection was reset".to_owned()
        }
        io::ErrorKind::UnexpectedEof => "the connection closed before the answer was complete".to_owned(),
        io::ErrorKind::TimedOut => "no connection within the time limit".to_owned(),
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            "the network does not reach it".to_owned()
        }
        _ => match e
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        {
            Some(tls) => format!("TLS failed ({tls})"),
            None => e.to_string(),
        },
    }
}

fn status_text(status: u16) -> String {
    let reason = match status {
        400 => " Bad Request",
        401 => " Unauthorized",
        403 => " Forbidden",
        404 => " Not Found",
        407 => " Proxy Authentication Required",
        410 => " Gone",
        429 => " Too Many Requests",
        500 => " Internal Server Error",
        502 => " Bad Gateway",
        503 => " Service Unavailable",
        504 => " Gateway Timeout",
        _ => "",
    };
    format!("{status}{reason}")
}
