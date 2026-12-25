//! Reglas de red: solo HTTPS, solo dominios declarados y nunca direcciones locales.

use std::net::IpAddr;
use url::{Host, Url};

/// Política de red de una llamada. `allow_loopback_http` existe solo para las pruebas.
#[derive(Debug, Clone, Default)]
pub struct NetworkPolicy {
    pub allow_loopback_http: bool,
}

pub fn host_allowed(patterns: &[String], host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    patterns
        .iter()
        .any(|pattern| match pattern.strip_prefix("*.") {
            Some(suffix) => host.len() > suffix.len() + 1 && host.ends_with(&format!(".{suffix}")),
            None => host == *pattern,
        })
}

pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || a == 0
                || (a == 100 && (b & 0xc0) == 64)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 224)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// Comprueba una URL antes de cada petición, incluidas las redirecciones.
pub fn check_url(raw: &str, patterns: &[String], policy: &NetworkPolicy) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| format!("URL inválida: {raw}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Las URL con usuario o contraseña no están permitidas.".into());
    }
    match (url.scheme(), url.host()) {
        ("http", Some(Host::Ipv4(ip))) if policy.allow_loopback_http && ip.is_loopback() => Ok(url),
        ("https", Some(Host::Domain(domain))) => {
            if host_allowed(patterns, domain) {
                return Ok(url);
            }
            Err(format!(
                "La extensión no declaró permiso para conectarse a {domain}."
            ))
        }
        ("https", Some(_)) => Err("Las extensiones no pueden conectarse a direcciones IP.".into()),
        _ => Err("Las extensiones solo pueden usar HTTPS.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matches_subdomains_only() {
        let p = vec!["*.scdn.co".to_string(), "api.deezer.com".to_string()];
        assert!(host_allowed(&p, "i.scdn.co"));
        assert!(host_allowed(&p, "API.DEEZER.COM."));
        assert!(!host_allowed(&p, "scdn.co"));
        assert!(!host_allowed(&p, "evilscdn.co"));
        assert!(!host_allowed(&p, "deezer.com"));
    }

    #[test]
    fn urls_need_https_and_permission() {
        let p = vec!["api.example.com".to_string()];
        let strict = NetworkPolicy::default();
        assert!(check_url("https://api.example.com/x?q=1", &p, &strict).is_ok());
        assert!(check_url("http://api.example.com/x", &p, &strict).is_err());
        assert!(check_url("https://other.example.com/", &p, &strict).is_err());
        assert!(check_url("https://user:pw@api.example.com/", &p, &strict).is_err());
        assert!(check_url("https://127.0.0.1/", &p, &strict).is_err());
        assert!(check_url("file:///C:/Windows", &p, &strict).is_err());
        assert!(check_url("http://127.0.0.1:9/", &p, &strict).is_err());
        let test = NetworkPolicy {
            allow_loopback_http: true,
        };
        assert!(check_url("http://127.0.0.1:9/", &p, &test).is_ok());
    }

    #[test]
    fn private_addresses_are_not_public() {
        for ip in [
            "10.0.0.1",
            "192.168.1.2",
            "127.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "::ffff:192.168.0.1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "2606:4700::1111"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
    }
}
