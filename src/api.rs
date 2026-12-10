use crate::config::Site;
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::Value;

/// Minimal phpIPAM REST client. Responses look like `{"code":..,"success":..,"data":..}`.
pub struct Client {
    base: String,
    token: String,
}

impl Client {
    pub fn new(site: &Site, token: &str) -> Self {
        Self {
            base: format!("{}/api/{}", site.url.trim_end_matches('/'), site.app_id),
            token: token.to_owned(),
        }
    }

    /// GET a collection. A 404 means "no results" in phpIPAM, so it comes back as an empty list.
    pub fn list(&self, path: &str) -> Result<Vec<Value>> {
        let url = format!("{}/{}", self.base, path.trim_start_matches('/'));
        match ureq::get(&url).header("token", &self.token).call() {
            Ok(mut resp) => {
                let body: Value = resp.body_mut().read_json().with_context(|| format!("reading {url}"))?;
                Ok(match body.get("data") {
                    Some(Value::Array(items)) => items.clone(),
                    _ => Vec::new(),
                })
            }
            Err(ureq::Error::StatusCode(404)) => Ok(Vec::new()),
            Err(ureq::Error::StatusCode(401)) => {
                bail!("phpIPAM rejected the saved token (401); run `phpipam login` again")
            }
            Err(e) => Err(e).with_context(|| format!("GET {url}")),
        }
    }
}

/// Sign in with HTTP basic auth and return `(token, expires)`.
pub fn login(site: &Site, password: &str) -> Result<(String, String)> {
    let url = format!("{}/api/{}/user/", site.url.trim_end_matches('/'), site.app_id);
    let auth = format!("Basic {}", STANDARD.encode(format!("{}:{}", site.username, password)));
    let mut resp = match ureq::post(&url).header("Authorization", &auth).send_empty() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(401)) => bail!("login failed: wrong username or password"),
        Err(ureq::Error::StatusCode(403)) => bail!("login failed: access denied (check the app ID and its permissions)"),
        Err(e) => return Err(e).with_context(|| format!("POST {url}")),
    };
    let body: Value = resp.body_mut().read_json()?;
    let data = body.get("data").context("login response had no `data` field")?;
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .context("login response had no token")?
        .to_owned();
    let expires = data.get("expires").and_then(Value::as_str).unwrap_or_default().to_owned();
    Ok((token, expires))
}
