//! A strict parser for the `http(s)` URLs the config stores and the
//! redirects servers send. It accepts what the HTTP client can send and
//! nothing more: ASCII, no whitespace, no user info, no fragment.

/// A parsed `http(s)` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    /// Lowercase; an IPv6 literal keeps its brackets.
    pub host: String,
    /// The effective port: the scheme's default when none is given.
    pub port: u16,
    /// Path and query; `/` when empty.
    pub path: String,
}

impl Url {
    /// Same scheme, host and port. A downgrade from HTTPS is another origin.
    #[must_use]
    pub fn same_origin(&self, other: &Self) -> bool {
        self.https == other.https && self.host == other.host && self.port == other.port
    }

    fn scheme(&self) -> &'static str {
        if self.https { "https" } else { "http" }
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}://{}:{}{}", self.scheme(), self.host, self.port, self.path)
    }
}

const MAX_LEN: usize = 2048;

/// Parses an absolute `http://` or `https://` URL.
///
/// # Errors
/// A short reason in Chinese.
pub fn parse(s: &str) -> Result<Url, &'static str> {
    if s.len() > MAX_LEN {
        return Err("URL 过长");
    }
    if !s.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("URL 含空白、控制字符或非 ASCII 字符");
    }
    let lower = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    let (https, rest) = if lower.starts_with("https://") {
        (true, &s[8..])
    } else if lower.starts_with("http://") {
        (false, &s[7..])
    } else {
        return Err("URL 必须以 http:// 或 https:// 开头");
    };
    if rest.contains('#') {
        return Err("URL 不能带 #片段");
    }
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    if authority.contains('@') {
        return Err("URL 不能带用户名或密码");
    }
    let (host, port) = host_port(authority, https)?;
    let path = match path.chars().next() {
        None => "/".to_owned(),
        Some('?') => format!("/{path}"),
        Some(_) => path.to_owned(),
    };
    Ok(Url {
        https,
        host,
        port,
        path,
    })
}

fn host_port(authority: &str, https: bool) -> Result<(String, u16), &'static str> {
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']').ok_or("IPv6 地址缺少 ]")?;
        authority[1..end]
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| "IPv6 地址无效")?;
        let after = &authority[end + 1..];
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':').ok_or("端口无效")?)
        };
        (&authority[..=end], port)
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if host.is_empty() || host.len() > 253 {
        return Err("URL 缺少主机名或主机名过长");
    }
    if !host.starts_with('[')
        && !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    {
        return Err("主机名含无效字符");
    }
    let port = match port {
        None if https => 443,
        None => 80,
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            p.parse::<u16>().ok().filter(|p| *p != 0).ok_or("端口无效")?
        }
        Some(_) => return Err("端口无效"),
    };
    Ok((host.to_ascii_lowercase(), port))
}

/// Resolves a redirect `location` against `base`.
///
/// # Errors
/// The result is no valid URL.
pub fn join(base: &Url, location: &str) -> Result<Url, &'static str> {
    let lower = location.get(..8).unwrap_or(location).to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return parse(location);
    }
    if let Some(rest) = location.strip_prefix("//") {
        return parse(&format!("{}://{rest}", base.scheme()));
    }
    let path = if location.starts_with('/') {
        location.to_owned()
    } else {
        let dir = base.path.split('?').next().unwrap_or("/");
        let dir = &dir[..=dir.rfind('/').unwrap_or(0)];
        format!("{dir}{location}")
    };
    parse(&format!("{}://{}:{}{path}", base.scheme(), base.host, base.port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_urls() {
        let u = parse("HTTPS://Example.COM/push?a=1").unwrap();
        assert_eq!(
            (u.https, u.host.as_str(), u.port, u.path.as_str()),
            (true, "example.com", 443, "/push?a=1")
        );
        let u = parse("http://192.168.77.8:8080").unwrap();
        assert_eq!((u.port, u.path.as_str()), (8080, "/"));
        let u = parse("http://[fd00::1]:81/x").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("[fd00::1]", 81));
        assert_eq!(parse("http://h?q=1").unwrap().path, "/?q=1");
    }

    #[test]
    fn invalid_urls() {
        for bad in [
            "ftp://h/",
            "http://",
            "http:///x",
            "http://h:0/",
            "http://h:99999/",
            "http://h:/",
            "http://h:8a/",
            "http://h:+80/",
            "http://user:pw@h/",
            "http://h/a b",
            "http://h/#frag",
            "http://h\u{7f}/",
            "http://hé/",
            "http://h$/",
            "http://[zz]/",
            "http://[::1]x/",
            "https//h/",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&format!("http://h/{}", "a".repeat(MAX_LEN))).is_err());
    }

    #[test]
    fn origins() {
        let a = parse("https://h/a").unwrap();
        assert!(a.same_origin(&parse("https://H:443/b").unwrap()));
        assert!(!a.same_origin(&parse("http://h/a").unwrap()), "downgrade");
        assert!(!a.same_origin(&parse("https://h:8443/a").unwrap()));
        assert!(!a.same_origin(&parse("https://h2/a").unwrap()));
    }

    #[test]
    fn redirect_targets() {
        let base = parse("https://h:8443/api/v1/push?x=1").unwrap();
        assert_eq!(join(&base, "/login").unwrap().to_string(), "https://h:8443/login");
        assert_eq!(join(&base, "next").unwrap().to_string(), "https://h:8443/api/v1/next");
        assert_eq!(join(&base, "//other/x").unwrap().to_string(), "https://other:443/x");
        assert_eq!(join(&base, "http://h:8443/x").unwrap().to_string(), "http://h:8443/x");
        assert!(join(&base, "/a b").is_err());
    }
}
