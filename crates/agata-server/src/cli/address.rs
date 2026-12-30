//! The address of a server. No message repeats one that cannot be used, because it may
//! have a password in it.

use std::fmt;

use url::{Host, Url};

use super::Failure;

#[derive(Debug)]
pub(super) struct Address {
    pub is_tls: bool,
    pub host: Host<String>,
    pub port: u16,
    /// The value of the header `Host`.
    pub authority: String,
    /// In front of the paths of the API, without a slash at the end.
    base: String,
}

impl Address {
    pub fn parse(text: &str) -> Result<Self, Failure> {
        let unusable = |why: &str| {
            Failure::Usage(format!(
                "the address of the server cannot be used: {why}, such as http://127.0.0.1:8080"
            ))
        };
        let form = "it needs http:// or https:// and a host";
        let url = Url::parse(text).map_err(|_| unusable(form))?;
        let is_tls = match url.scheme() {
            "http" => false,
            "https" => true,
            _ => return Err(unusable(form)),
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err(unusable("it must not have a user or a password"));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(unusable("it must not have anything behind the path"));
        }
        let host = url.host().ok_or_else(|| unusable(form))?.to_owned();
        // Both schemes have a default.
        let port = url.port_or_known_default().ok_or_else(|| unusable(form))?;
        let authority = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        let base = url.path().trim_end_matches('/').to_owned();
        Ok(Self {
            is_tls,
            host,
            port,
            authority,
            base,
        })
    }

    /// The target of a request. The names and values of `query` are escaped.
    pub fn target(&self, path: &str, query: &[(&str, String)]) -> String {
        let mut target = format!("{}/api/v1{path}", self.base);
        if !query.is_empty() {
            let mut escaped = url::form_urlencoded::Serializer::new(String::new());
            escaped.extend_pairs(query);
            target += "?";
            target += &escaped.finish();
        }
        target
    }
}

/// Without the path, which can be a secret.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.is_tls { "https" } else { "http" };
        write!(f, "{scheme}://{}", self.authority)
    }
}

#[cfg(test)]
mod tests {
    use super::Address;

    #[test]
    fn an_address_becomes_a_host_and_targets() {
        for (text, shown, port, target) in [
            ("http://h", "http://h", 80, "/api/v1/x"),
            ("https://h/", "https://h", 443, "/api/v1/x"),
            ("https://h:443", "https://h", 443, "/api/v1/x"),
            (
                "http://h:8080/a/b//",
                "http://h:8080",
                8080,
                "/a/b/api/v1/x",
            ),
            (
                "http://[::1]:81/ä",
                "http://[::1]:81",
                81,
                "/%C3%A4/api/v1/x",
            ),
            (
                "HTTP://Bücher.example",
                "http://xn--bcher-kva.example",
                80,
                "/api/v1/x",
            ),
        ] {
            let Ok(address) = Address::parse(text) else {
                panic!("{text} is refused");
            };
            assert_eq!(address.to_string(), shown);
            assert_eq!(address.port, port);
            assert_eq!(address.target("/x", &[]), target);
        }
    }
}
