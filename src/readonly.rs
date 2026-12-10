//! The read-only guarantee.
//!
//! This tool never changes data in phpIPAM. Every HTTP request goes through
//! [`crate::api::Client`]'s single send function, which calls [`check`] first. A request that is
//! not on the list below is refused before anything goes on the network.
//!
//! What is allowed:
//! - `POST user/` to sign in. This gets a session token and changes no IPAM data.
//! - `DELETE user/` for `logout --revoke`. This invalidates the token and nothing else.
//! - `GET` on the endpoints in [`READ_ENDPOINTS`] only.
//!
//! "GET only" alone would not be enough: phpIPAM has GET endpoints with side effects, for
//! example `GET addresses/{id}/ping/` pings the host and writes its `lastSeen`. So reads are an
//! allowlist of exact endpoint shapes, too. Adding an endpoint means adding it here, after
//! checking in phpIPAM's controller (`functions/api/controllers/*.php`) that its GET handler only
//! reads.
//!
//! There is no PUT or PATCH in [`Method`] at all, so neither can be expressed.

use anyhow::{Result, bail};
use std::{fmt, net::IpAddr};

/// The only HTTP methods the client can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Delete => "DELETE",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// GET endpoints the CLI may call, relative to `/api/{app_id}/`.
/// `{id}` is a decimal id; `{ip}` is an IPv4 or IPv6 address.
pub const READ_ENDPOINTS: &[&str] = &[
    "sections/",
    "sections/{id}/",
    "subnets/",
    "subnets/{id}/",
    "folders/",
    "vlan/",
    "tools/locations/",
    "tools/locations/{id}/",
    "addresses/search/{ip}/",
    // Every address, and the address states, for the cache (`cache sync` and the TUI).
    "addresses/",
    "addresses/tags/",
    // Fallback for servers that can't list every address at once.
    "subnets/{id}/addresses/",
];

/// The sign-in / sign-out endpoint, the only one that takes POST or DELETE.
pub const USER_ENDPOINT: &str = "user/";

/// Refuse anything that is not a read, a sign-in, or a token revoke.
pub fn check(method: Method, path: &str) -> Result<()> {
    let ok = match method {
        Method::Get => READ_ENDPOINTS.iter().any(|pattern| matches(pattern, path)),
        Method::Post | Method::Delete => path == USER_ENDPOINT,
    };
    if !ok {
        bail!(
            "refused {method} {path:?}: phpipam is read-only and only calls a fixed list of phpIPAM read endpoints \
             (this is a bug in phpipam, please report it)"
        );
    }
    Ok(())
}

/// Segment-by-segment match. Paths must end in `/` like phpIPAM's own URLs, and anything that is
/// not a plain segment (`..`, `?`, `%`, empty segments) fails to match.
fn matches(pattern: &str, path: &str) -> bool {
    let (Some(pattern), Some(path)) = (pattern.strip_suffix('/'), path.strip_suffix('/')) else {
        return false;
    };
    let pat: Vec<&str> = pattern.split('/').collect();
    let got: Vec<&str> = path.split('/').collect();
    pat.len() == got.len()
        && pat.iter().zip(&got).all(|(p, g)| match *p {
            "{id}" => !g.is_empty() && g.len() <= 20 && g.bytes().all(|b| b.is_ascii_digit()),
            "{ip}" => g.parse::<IpAddr>().is_ok(),
            literal => literal == *g,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_read_the_cli_makes_is_allowed() {
        for path in [
            "sections/",
            "sections/3/",
            "subnets/",
            "subnets/11/",
            "folders/",
            "vlan/",
            "tools/locations/",
            "tools/locations/2/",
            "addresses/search/10.10.1.10/",
            "addresses/search/2001:db8:10::10/",
            "addresses/",
            "addresses/tags/",
            "subnets/11/addresses/",
        ] {
            check(Method::Get, path).unwrap_or_else(|e| panic!("{path}: {e}"));
        }
        check(Method::Post, "user/").unwrap();
        check(Method::Delete, "user/").unwrap();
    }

    #[test]
    fn writes_are_refused() {
        for path in ["subnets/", "subnets/11/", "addresses/", "addresses/15/", "sections/", "vlan/", "tools/locations/"]
        {
            assert!(check(Method::Post, path).is_err(), "POST {path} must be refused");
            assert!(check(Method::Delete, path).is_err(), "DELETE {path} must be refused");
        }
        // Only the exact sign-in path, not lookalikes.
        for path in ["user", "/user/", "user/x/", "user/?a=1", "users/", "user/../subnets/"] {
            assert!(check(Method::Post, path).is_err(), "POST {path} must be refused");
            assert!(check(Method::Delete, path).is_err(), "DELETE {path} must be refused");
        }
    }

    #[test]
    fn gets_with_side_effects_are_refused() {
        for path in [
            // pings the host and writes lastSeen
            "addresses/15/ping/",
            // not used by the CLI, so not allowed even though they only read
            "addresses/15/",
            "addresses/tags/2/",
            "subnets/11/addresses/10.10.1.10/",
            "subnets/11/changelog/",
            "tools/",
            "user/",
            "devices/",
        ] {
            assert!(check(Method::Get, path).is_err(), "GET {path} must be refused");
        }
    }

    #[test]
    fn path_tricks_do_not_match() {
        for path in [
            "subnets",
            "subnets//",
            "subnets/../addresses/15/ping/",
            "subnets/11/../../addresses/15/ping/",
            "subnets/11/?filter_by=x",
            "subnets/11%2f../",
            "subnets/-1/",
            "subnets/1e3/",
            "subnets/ 1/",
            "subnets/11/usage/",
            "addresses/search/not-an-ip/",
            "addresses/search/10.0.0.1/../../ping/",
            "addresses/search/../15/ping/",
            "SUBNETS/",
            "",
            "/",
        ] {
            assert!(check(Method::Get, path).is_err(), "GET {path:?} must be refused");
        }
    }

    #[test]
    fn every_allowlisted_pattern_is_well_formed() {
        for p in READ_ENDPOINTS {
            assert!(p.ends_with('/') && !p.starts_with('/'), "{p}");
            assert!(!p.contains("user"), "{p}: the user endpoint is not a read");
        }
    }
}
