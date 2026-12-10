//! Minimal phpIPAM REST client.
//!
//! Every phpIPAM API response is a JSON envelope:
//! `{"code": 200, "success": true, "data": ...}` or `{"code": 500, "success": false, "message": "..."}`.
//! Errors keep phpIPAM's own message (for example "Invalid username or password"), because the
//! HTTP status alone is often misleading: phpIPAM answers a wrong password with a 500.
//!
//! All requests go through [`Client::send`], which enforces the read-only allowlist in
//! [`crate::readonly`] before anything reaches the network.

use crate::config::Server;
use crate::readonly::{self, Method};
use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{fmt, fs, path::Path, sync::Arc, time::Duration};
use ureq::{
    Agent,
    http::{Request, Response},
    tls::{Certificate, PemItem, RootCerts, TlsConfig},
};

const TIMEOUT: Duration = Duration::from_secs(30);
/// phpIPAM returns whole tables in one response, which can be large on big installs.
const MAX_BODY: u64 = 256 * 1024 * 1024;

/// An error that phpIPAM itself reported, with its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "phpIPAM said: {} (HTTP {})", self.message, self.status)
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// phpIPAM answers both a revoked and an expired token with 401 "Unauthorized".
    pub fn is_unauthorized(err: &anyhow::Error) -> bool {
        err.downcast_ref::<ApiError>().is_some_and(|a| a.status == 401)
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    success: Value,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Value,
}

/// A configured HTTP agent plus the API base URL for one server.
pub struct Client {
    agent: Agent,
    base: String,
    token: Option<String>,
}

impl Client {
    /// A client with no token yet (for logging in).
    pub fn new(server: &Server) -> Result<Self> {
        Ok(Self {
            agent: agent(server.ca_file.as_deref())?,
            base: format!("{}/api/{}", server.url.trim_end_matches('/'), server.app_id),
            token: None,
        })
    }

    pub fn with_token(server: &Server, token: &str) -> Result<Self> {
        let mut c = Self::new(server)?;
        c.token = Some(token.to_owned());
        Ok(c)
    }

    /// The one place an HTTP request is made. It refuses anything [`readonly::check`] does not
    /// allow, sends the saved token (or the given basic-auth header for sign-in), and returns the
    /// envelope's `data`.
    fn send(&self, method: Method, path: &str, basic_auth: Option<&str>) -> Result<Value> {
        readonly::check(method, path)?;
        let url = format!("{}/{}", self.base, path);
        let mut req = Request::builder().method(method.as_str()).uri(&url);
        if let Some(auth) = basic_auth {
            req = req.header("Authorization", auth);
        } else if let Some(t) = &self.token {
            req = req.header("token", t);
        }
        let req = req.body(()).with_context(|| format!("building {method} {url}"))?;
        let resp = self.agent.run(req).map_err(|e| transport_error(e, method.as_str(), &url))?;
        read_envelope(resp, &url)
    }

    /// Sign in with HTTP basic auth and return `(token, expires)`.
    pub fn login(&self, username: &str, password: &str) -> Result<(String, String)> {
        let auth = format!("Basic {}", STANDARD.encode(format!("{username}:{password}")));
        let data = self.send(Method::Post, readonly::USER_ENDPOINT, Some(&auth)).map_err(login_hint)?;
        let token = data.get("token").and_then(Value::as_str).context("login response had no token")?.to_owned();
        let expires = data.get("expires").and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok((token, expires))
    }

    /// Revoke the token on the server. phpIPAM keeps one token per user, so this also signs out
    /// any other API client using the same account.
    pub fn logout(&self) -> Result<()> {
        self.send(Method::Delete, readonly::USER_ENDPOINT, None)?;
        Ok(())
    }

    fn get_data(&self, path: &str) -> Result<Value> {
        self.send(Method::Get, path, None)
    }

    /// GET a collection. phpIPAM answers "nothing found" with a 404 envelope, which becomes an
    /// empty list. A 404 that is not a phpIPAM envelope (a wrong URL) is still an error.
    pub fn list<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        match self.get_data(path) {
            Ok(Value::Array(items)) => items
                .into_iter()
                .map(|v| serde_json::from_value(v).with_context(|| format!("unexpected item shape from {path}")))
                .collect(),
            Ok(Value::Null) => Ok(Vec::new()),
            Ok(other) => bail!("expected a list from {path}, got {}", kind(&other)),
            Err(e) if is_not_found(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// GET one object, or `None` if phpIPAM says it does not exist.
    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>> {
        match self.get_data(path) {
            Ok(v @ Value::Object(_)) => {
                Ok(Some(serde_json::from_value(v).with_context(|| format!("unexpected shape from {path}"))?))
            }
            Ok(other) => bail!("expected an object from {path}, got {}", kind(&other)),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn is_not_found(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>().is_some_and(|a| a.status == 404)
}

fn login_hint(e: anyhow::Error) -> anyhow::Error {
    let hint = match e.downcast_ref::<ApiError>() {
        Some(a) if a.message.contains("Invalid application id") => {
            "check --app-id against Administration > API in phpIPAM"
        }
        Some(a) if a.message.contains("SSL connection is required") => {
            "the API app requires HTTPS; use an https:// URL (or set the app's security to none and allow it in config.php)"
        }
        Some(a) if a.message.contains("API server disabled") => {
            "enable the API in phpIPAM under Administration > Settings"
        }
        Some(_) => return e.context("login failed"),
        None => return e,
    };
    e.context(format!("login failed ({hint})"))
}

/// Network-level failure, with a hint for the common certificate problem.
fn transport_error(e: ureq::Error, method: &str, url: &str) -> anyhow::Error {
    let text = e.to_string();
    let err = anyhow::Error::new(e).context(format!("{method} {url}"));
    if text.contains("invalid peer certificate") {
        err.context(
            "the server's TLS certificate is not trusted; if it is signed by an internal CA, \
             pass its PEM file with `phpipam login <NAME> --ca-file <PATH>` or add it to the system trust store",
        )
    } else {
        err
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// Turn an HTTP response into the envelope's `data`, or an error carrying phpIPAM's message.
fn read_envelope(mut resp: Response<ureq::Body>, url: &str) -> Result<Value> {
    let status = resp.status().as_u16();
    if resp.status().is_redirection() {
        let to = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("?").to_owned();
        bail!(
            "{url} redirected to {to} instead of answering; check that the server URL is phpIPAM's base URL \
             (and uses https:// if the server redirects HTTP to HTTPS)"
        );
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .with_context(|| format!("reading response from {url}"))?;
    parse_envelope(status, &body).with_context(|| url.to_owned())
}

fn parse_envelope(status: u16, body: &str) -> Result<Value> {
    let env: Envelope = match serde_json::from_str(body) {
        Ok(env) => env,
        Err(_) => {
            let snippet: String = body.chars().take(120).collect();
            bail!("HTTP {status}, and the response is not phpIPAM JSON (is the URL right?): {snippet:?}");
        }
    };
    let success = match &env.success {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_u64() == Some(1),
        Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => false,
    };
    if success && (200..300).contains(&status) {
        return Ok(env.data);
    }
    let message = env.message.filter(|m| !m.is_empty()).unwrap_or_else(|| "no message".to_owned());
    Err(anyhow!(ApiError { status, message }))
}

/// HTTP agent: no redirects (so the token header is never replayed to another host), a timeout,
/// HTTP errors returned as responses (so phpIPAM's message can be read), and TLS roots from the
/// system trust store plus the server's optional CA file.
fn agent(ca_file: Option<&Path>) -> Result<Agent> {
    let tls = TlsConfig::builder().root_certs(root_certs(ca_file)?).build();
    Ok(Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("phpipam-cli/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .build()
        .new_agent())
}

fn root_certs(ca_file: Option<&Path>) -> Result<RootCerts> {
    // Honors SSL_CERT_FILE / SSL_CERT_DIR, and reads the OS store on macOS and Windows.
    let mut certs: Vec<Certificate<'static>> = rustls_native_certs::load_native_certs()
        .certs
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned())
        .collect();

    if let Some(path) = ca_file {
        let pem = fs::read(path).with_context(|| format!("reading CA file {}", path.display()))?;
        let before = certs.len();
        for item in ureq::tls::parse_pem(&pem) {
            if let PemItem::Certificate(c) = item.with_context(|| format!("parsing CA file {}", path.display()))? {
                certs.push(c);
            }
        }
        if certs.len() == before {
            bail!("CA file {} has no PEM certificates", path.display());
        }
    }

    Ok(if certs.is_empty() { RootCerts::WebPki } else { RootCerts::Specific(Arc::new(certs)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        fs::read_to_string(format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn api_err(r: Result<Value>) -> ApiError {
        r.unwrap_err().downcast::<ApiError>().unwrap()
    }

    #[test]
    fn wrong_password_keeps_phpipam_message() {
        let e = api_err(parse_envelope(500, &fixture("login_bad_password")));
        assert_eq!(e, ApiError { status: 500, message: "Invalid username or password".into() });
    }

    #[test]
    fn expired_token_is_unauthorized() {
        let e = parse_envelope(401, &fixture("expired_token")).unwrap_err();
        assert!(ApiError::is_unauthorized(&e));
        assert!(e.to_string().contains("Unauthorized"));
    }

    #[test]
    fn login_ok_has_token() {
        let data = parse_envelope(200, &fixture("login_ok")).unwrap();
        assert!(data["token"].as_str().is_some_and(|t| !t.is_empty()));
    }

    #[test]
    fn search_miss_is_a_404_api_error() {
        let e = api_err(parse_envelope(404, &fixture("search_miss")));
        assert_eq!(e.status, 404);
    }

    #[test]
    fn html_is_not_mistaken_for_an_empty_result() {
        let r = parse_envelope(404, "<html><body>Not Found</body></html>");
        let e = r.unwrap_err();
        assert!(e.downcast_ref::<ApiError>().is_none(), "a non-JSON 404 must not read as 'nothing found'");
        assert!(e.to_string().contains("not phpIPAM JSON"));
    }

    #[test]
    fn success_false_with_200_is_an_error() {
        let e = api_err(parse_envelope(200, r#"{"code":200,"success":false,"message":"odd"}"#));
        assert_eq!(e.message, "odd");
    }

    #[test]
    fn login_hint_explains_ssl_and_app_id() {
        let ssl = login_hint(anyhow!(ApiError { status: 503, message: "SSL connection is required for API".into() }));
        assert!(format!("{ssl:#}").contains("https://"));
        let app = login_hint(anyhow!(ApiError { status: 400, message: "Invalid application id".into() }));
        assert!(format!("{app:#}").contains("--app-id"));
    }

    /// One-shot HTTP server on localhost that answers with a canned response and reports the
    /// request it got.
    fn serve(status: &str, extra_headers: &str, body: String) -> (Server, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let status = status.to_owned();
        let extra = extra_headers.to_owned();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            req
        });
        let server = Server {
            url: format!("http://127.0.0.1:{port}"),
            app_id: "tui".into(),
            username: "admin".into(),
            ca_file: None,
        };
        (server, handle)
    }

    #[test]
    fn list_sends_token_and_parses_items() {
        let (server, h) = serve("200 OK", "", fixture("vlans"));
        let vlans: Vec<crate::model::Vlan> = Client::with_token(&server, "tok123").unwrap().list("vlan/").unwrap();
        assert_eq!(vlans.iter().find(|v| v.id == 3).map(|v| v.number), Some(110));
        let req = h.join().unwrap();
        assert!(req.starts_with("GET /api/tui/vlan/ HTTP/1.1"), "{req}");
        assert!(req.to_ascii_lowercase().contains("token: tok123"), "{req}");
    }

    #[test]
    fn phpipam_404_is_an_empty_list() {
        let (server, h) = serve("404 Not Found", "", fixture("search_miss"));
        let hits: Vec<Value> = Client::with_token(&server, "t").unwrap().list("addresses/search/10.99.99.99/").unwrap();
        assert!(hits.is_empty());
        h.join().unwrap();
    }

    #[test]
    fn login_error_carries_phpipam_message() {
        let (server, h) = serve("500 Internal Server Error", "", fixture("login_bad_password"));
        let err = Client::new(&server).unwrap().login("admin", "wrong").unwrap_err();
        assert!(format!("{err:#}").contains("Invalid username or password"), "{err:#}");
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /api/tui/user/"), "{req}");
        assert!(req.contains(&format!("Basic {}", STANDARD.encode("admin:wrong"))), "{req}");
    }

    #[test]
    fn redirects_are_not_followed() {
        // Following would replay the token header to wherever the redirect points.
        let (server, h) =
            serve("302 Found", "Location: https://elsewhere.example/index.php?page=login\r\n", String::new());
        let err = Client::with_token(&server, "secret").unwrap().list::<Value>("sections/").unwrap_err();
        assert!(err.to_string().contains("redirected to https://elsewhere.example"), "{err:#}");
        h.join().unwrap();
    }

    #[test]
    fn refused_requests_never_reach_the_network() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Server {
            url: format!("http://127.0.0.1:{port}"),
            app_id: "tui".into(),
            username: "a".into(),
            ca_file: None,
        };
        let c = Client::with_token(&server, "t").unwrap();

        let err = c.list::<Value>("addresses/15/ping/").unwrap_err();
        assert!(err.to_string().contains("read-only"), "{err:#}");
        assert!(c.get::<Value>("subnets/11/../../addresses/15/ping/").is_err());
        assert!(c.send(Method::Post, "subnets/", None).is_err());
        assert!(c.send(Method::Delete, "subnets/11/", None).is_err());

        match listener.accept() {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            other => panic!("a refused request opened a connection: {other:?}"),
        }
    }

    #[test]
    fn get_one_object() {
        let (server, h) = serve("200 OK", "", fixture("subnet_11"));
        let s: crate::model::Subnet = Client::with_token(&server, "t").unwrap().get("subnets/11/").unwrap().unwrap();
        assert_eq!(s.cidr(), "10.10.1.0/24");
        h.join().unwrap();
    }

    #[test]
    fn ca_file_without_certs_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("empty.pem");
        fs::write(&p, "not a cert").unwrap();
        assert!(root_certs(Some(&p)).is_err());
    }
}
