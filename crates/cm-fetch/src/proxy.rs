//! Proxy settings from the environment.

use std::collections::BTreeMap;
use std::net::IpAddr;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use percent_encoding::percent_decode_str;
use url::{Host, Url};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    /// Connect to the proxy itself with TLS.
    pub tls: bool,
    pub host: String,
    pub port: u16,
    /// Value of `Proxy-Authorization`. It goes to the proxy and to nobody else.
    pub authorization: Option<String>,
}

impl Proxy {
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let url = if value.contains("://") {
            Url::parse(value).ok()?
        } else {
            Url::parse(&format!("http://{value}")).ok()?
        };
        let tls = match url.scheme() {
            "http" => false,
            "https" => true,
            _ => return None,
        };
        let authorization = (!url.username().is_empty() || url.password().is_some()).then(|| {
            let mut pair: Vec<u8> = percent_decode_str(url.username()).collect();
            pair.push(b':');
            pair.extend(percent_decode_str(url.password().unwrap_or_default()));
            format!("Basic {}", BASE64_STANDARD.encode(pair))
        });
        Some(Self {
            tls,
            host: bare_host(&url)?,
            port: url.port_or_known_default()?,
            authorization,
        })
    }
}

/// Host of a URL as the resolver and TLS want it: without brackets.
pub fn bare_host(url: &Url) -> Option<String> {
    Some(match url.host()? {
        Host::Domain(name) => name.to_owned(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    })
}

/// A variable with its name, so that an error can name it.
#[derive(Debug, Clone)]
struct Setting {
    variable: &'static str,
    proxy: Option<Proxy>,
}

#[derive(Debug, Clone)]
pub struct Proxies {
    http: Option<Setting>,
    https: Option<Setting>,
    bypass: Vec<String>,
}

impl Proxies {
    /// Lower case wins, as in curl. In a CGI process a request header `Proxy:` becomes `HTTP_PROXY`, so the upper
    /// case form is ignored there.
    pub fn from_vars(vars: &BTreeMap<String, String>) -> Self {
        let setting = |names: &[&'static str]| {
            names.iter().find_map(|&variable| {
                let value = vars.get(variable).filter(|v| !v.trim().is_empty())?;
                Some(Setting {
                    variable,
                    proxy: Proxy::parse(value),
                })
            })
        };
        let http: &[&str] = if vars.contains_key("REQUEST_METHOD") {
            &["http_proxy", "all_proxy", "ALL_PROXY"]
        } else {
            &["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"]
        };
        Self {
            http: setting(http),
            https: setting(&["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]),
            bypass: ["no_proxy", "NO_PROXY"]
                .iter()
                .find_map(|name| vars.get(*name))
                .map(|list| {
                    list.split([',', ' '])
                        .map(|entry| entry.trim().to_ascii_lowercase())
                        .filter(|entry| !entry.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// The proxy for `url`, or `None` to connect directly. `Err` names a variable whose value cannot be used.
    pub fn select(&self, url: &Url) -> Result<Option<&Proxy>, &'static str> {
        let setting = if url.scheme() == "https" {
            &self.https
        } else {
            &self.http
        };
        let Some(setting) = setting else { return Ok(None) };
        if self.bypassed(url) {
            return Ok(None);
        }
        setting.proxy.as_ref().map(Some).ok_or(setting.variable)
    }

    fn bypassed(&self, url: &Url) -> bool {
        let Some(host) = bare_host(url) else { return false };
        let host = host.trim_end_matches('.');
        let ip: Option<IpAddr> = host.parse().ok();
        // A proxy can only reach its own loopback.
        if host == "localhost" || ip.is_some_and(|ip| ip.is_loopback()) {
            return true;
        }
        let port = url.port_or_known_default();
        self.bypass
            .iter()
            .any(|entry| entry == "*" || matches_entry(entry, host, ip, port))
    }
}

fn matches_entry(entry: &str, host: &str, ip: Option<IpAddr>, port: Option<u16>) -> bool {
    if let Some(ip) = ip {
        if let Some((network, bits)) = entry.split_once('/') {
            return in_network(ip, network, bits).unwrap_or(false);
        }
        // Before the port is split off, because an IPv6 address has colons of its own.
        if entry.trim_matches(['[', ']']).parse() == Ok(ip) {
            return true;
        }
    }
    let (name, wanted) = match entry.rsplit_once(':') {
        Some((name, digits)) if digits.parse::<u16>().is_ok() => (name, digits.parse().ok()),
        _ => (entry, None),
    };
    if wanted.is_some() && wanted != port {
        return false;
    }
    let name = name.trim_matches(['[', ']']);
    if let Some(ip) = ip {
        return name.parse() == Ok(ip);
    }
    let name = name.trim_start_matches('*').trim_start_matches('.');
    !name.is_empty() && is_or_below(host, name)
}

/// `host` is `domain` or a name below it.
pub fn is_or_below(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

fn in_network(ip: IpAddr, network: &str, bits: &str) -> Option<bool> {
    let bits: u32 = bits.parse().ok()?;
    let (ip, network, width) = match (ip, network.parse().ok()?) {
        (IpAddr::V4(a), IpAddr::V4(b)) => (u128::from(a.to_bits()), u128::from(b.to_bits()), 32_u32),
        (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits(), b.to_bits(), 128),
        _ => return Some(false),
    };
    let shift = width.checked_sub(bits)?;
    Some((ip ^ network).checked_shr(shift).unwrap_or(0) == 0)
}
