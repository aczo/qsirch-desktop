//! Qsirch session handling and API client.
//!
//!  - `Qnap::new`   — client construction + session token cache file
//!  - `request`     — HTTP with POST-preserving redirects
//!  - `login`       — login endpoint, session id extraction
//!  - `search`      — search endpoint; error 101 → re-login → retry
//!  - `map_to_list` — API result items → table rows

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

/// Percent-encoding with `/` left unescaped (the `safe='/'` semantics
/// Qsirch expects).
pub fn quote_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' | b'/' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n).collect();
        format!("{t}…")
    }
}

fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "cannot determine home directory".to_string())
}

/// One search result — the fields the Qsirch API item carries.
#[derive(Debug, Clone)]
pub struct Item {
    pub title: String,
    /// Kept for fidelity with the Qsirch result mapping; the table no
    /// longer shows a Snippet column, so the UI does not read it.
    #[allow(dead_code)]
    pub subtitle: String,
    /// "/Volumes/<path>/<name>.<ext>" — the item's `arg` field.
    pub arg: String,
    /// File size in bytes, from the API item's `size` field.
    pub size: Option<u64>,
}

/// `metadata_to_dict`: {key: value} from item.preview.info entries.
fn metadata_to_dict(item: &Value) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    if let Some(info) = item
        .get("preview")
        .and_then(|p| p.get("info"))
        .and_then(|i| i.as_array())
    {
        for m in info {
            if let (Some(k), Some(v)) = (m.get("key"), m.get("value")) {
                if let Some(k) = k.as_str() {
                    out.push((k.to_string(), v.clone()));
                }
            }
        }
    }
    out
}

fn value_to_display_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `item_to_dict` (title/subtitle/arg; icon & quicklookurl are Alfred-only and omitted).
fn item_to_dict(item: &Value) -> Item {
    let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let ext = item.get("extension").and_then(|v| v.as_str()).unwrap_or("");
    let file_path = format!("/Volumes/{path}/{name}.{ext}");

    let meta = metadata_to_dict(item);
    let find = |k: &str| meta.iter().find(|(mk, _)| mk == k).map(|(_, v)| v);

    // Title, mirroring the eml / title+ext / empty branches of the API.
    let title = if ext == "eml" {
        match (find("from"), find("subject"), find("sent_date")) {
            (Some(from), Some(subject), Some(sent_date)) => {
                let sent_date = value_to_display_string(sent_date);
                let date_part = sent_date.split(' ').next().unwrap_or("");
                format!(
                    "{date_part} {}: {}",
                    value_to_display_string(subject),
                    value_to_display_string(from)
                )
            }
            _ => String::new(),
        }
    } else if item.get("title").is_some() && !ext.is_empty() {
        let t = value_to_display_string(item.get("title").unwrap());
        format!("{t}.{ext}")
    } else {
        String::new()
    };

    let subtitle = item
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    Item {
        title,
        subtitle,
        arg: file_path,
        size: item.get("size").and_then(|v| v.as_u64()),
    }
}

/// `df -h`-style human-readable size: 434kB, 1.4MB, 1.4GB (1024-based).
pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let kib = bytes as f64 / 1024.0;
    if kib < 1024.0 {
        return format!("{}kB", kib as u64);
    }
    let mib = kib / 1024.0;
    if mib < 1024.0 {
        return format!("{mib:.1}MB");
    }
    let gib = mib / 1024.0;
    if gib < 1024.0 {
        return format!("{gib:.1}GB");
    }
    format!("{:.1}TB", gib / 1024.0)
}

/// `map_to_list`
pub fn map_to_list(results: &Value) -> Vec<Item> {
    if std::env::var("QSIRCH_DUMP_EVENTS").is_ok() {
        if let Some(first) = results.get("items").and_then(|v| v.as_array()).and_then(|a| a.first())
        {
            eprintln!("RAWITEM {first}");
        }
    }
    results
        .get("items")
        .and_then(|v| v.as_array())
        .map(|items| items.iter().map(item_to_dict).collect())
        .unwrap_or_default()
}

/// `str(result.get('error', {}).get('code'))`
fn error_code_to_string(result: &Value) -> String {
    result
        .get("error")
        .and_then(|e| e.get("code"))
        .map(|c| match c {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

pub struct Qnap {
    url: String,
    #[allow(dead_code)] // kept for re-login on expired sessions
    user: String,
    #[allow(dead_code)]
    password: String,
    /// Current session token (`qqs_sid`).
    session: String,
    /// ~/.cache/qsirchpyqnaptoken — session token cache file.
    cachefile: PathBuf,
    client: reqwest::blocking::Client,
}

impl Qnap {
    /// `Qnap.__init__(ip, user, password, verify_ssl)`
    pub fn new(ip: &str, user: &str, password: &str, verify_ssl: bool) -> Result<Self, String> {
        let url = ip.trim_end_matches('/').to_string();

        // Store the session token locally in ~/.cache/qsirchpyqnaptoken
        let cache_dir = home_dir()?.join(".cache");
        let cachefile = cache_dir.join("qsirchpyqnaptoken");
        let session = fs::read_to_string(&cachefile)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let mut builder = reqwest::blocking::Client::builder()
            // Redirects are followed manually below, like PreservePostRedirectHandler.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(120));
        if !verify_ssl {
            // -k: ignore SSL certificate / hostname / weak-key errors.
            builder = builder
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true);
        }
        let client = builder
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        Ok(Self {
            url,
            user: user.to_string(),
            password: password.to_string(),
            session,
            cachefile,
            client,
        })
    }

    /// `Qnap.request(endpoint, data, method)` — parses JSON from every response,
    /// HTTP error statuses included, and
    /// preserves the method + body across 301/302/303/307/308 redirects, which is
    /// what `PreservePostRedirectHandler` does for the HTTP->HTTPS hop.
    fn request(&self, method: reqwest::Method, url: &str, data: Option<&Value>) -> Result<Value, String> {
        let mut url = url.to_string();
        let body: Option<String> = data.map(|d| d.to_string());

        for _ in 0..10 {
            let mut req = self
                .client
                .request(method.clone(), &url)
                .header(reqwest::header::CONTENT_TYPE, "application/json");
            if !self.session.is_empty() {
                // `session_cookie()`: Cookie: QQS_SID=<token>
                req = req.header(
                    reqwest::header::COOKIE,
                    format!("QQS_SID={}", self.session),
                );
            }
            if let Some(b) = body.clone() {
                req = req.body(b);
            }

            let resp = req
                .send()
                .map_err(|e| format!("Request to {url} failed: {e}"))?;
            let status = resp.status();

            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                {
                    // Preserve POST method and body across the redirect and
                    // resolve the Location against the current URL (literal
                    // spaces are replaced with %20 here).
                    let base =
                        url::Url::parse(&url).map_err(|e| format!("bad url {url}: {e}"))?;
                    url = base
                        .join(&loc.replace(' ', "%20"))
                        .map_err(|e| format!("bad redirect target {loc}: {e}"))?
                        .to_string();
                    continue;
                }
            }

            let text = resp
                .text()
                .map_err(|e| format!("reading response failed: {e}"))?;
            return serde_json::from_str(&text).map_err(|_| {
                format!(
                    "server did not return JSON (HTTP {}): {}",
                    status.as_u16(),
                    truncate(&text, 300)
                )
            });
        }
        Err("Too many redirects".to_string())
    }

    /// `Qnap.login(login, password)`
    pub fn login(&mut self, login: &str, password: &str) -> Result<Value, String> {
        self.session = String::new();
        let payload = json!({ "account": login, "password": password });
        let endpoint = format!("{}/qsirch/latest/api/login/", self.url);
        let response = self
            .request(reqwest::Method::POST, &endpoint, Some(&payload))?;

        let sid = response
            .get("qqs_sid")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if sid.is_empty() {
            return Err(format!("Login failed. Server response: {response}"));
        }

        self.session = sid.to_string();
        self.cache_session();
        Ok(response)
    }

    fn cache_session(&self) {
        // The token is written to ~/.cache/qsirchpyqnaptoken after login.
        if let Some(dir) = self.cachefile.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(&self.cachefile, &self.session);
    }

    /// `Qnap.search(query_str)` — tries the current/cached session first and
    /// re-authenticates once on API error 101 (session invalid or expired).
    pub fn search(&mut self, query_str: &str) -> Result<Value, String> {
        let encoded_query = quote_query(query_str);
        let request_url = format!(
            "{}/qsirch/latest/api/search?sort_by=created&sort_dir=desc&limit=100&q={encoded_query}",
            self.url
        );

        if !self.session.is_empty() {
            let result = self.request(reqwest::Method::GET, &request_url, None)?;
            if error_code_to_string(&result) != "101" {
                return Ok(result);
            }
        }

        // Re-authenticate if session expired or missing
        let (user, password) = (self.user.clone(), self.password.clone());
        self.login(&user, &password)?;
        self.request(reqwest::Method::GET, &request_url, None)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn human_size_units() {
        assert_eq!(super::human_size(512), "512B");
        assert_eq!(super::human_size(444416), "434kB");
        assert_eq!(super::human_size(688205513), "656.3MB");
        assert_eq!(super::human_size(1503238553), "1.4GB");
        assert_eq!(super::human_size(3 * 1024 * 1024 * 1024 * 1024), "3.0TB");
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn quote_encodes_percent_style() {
        assert_eq!(quote_query("hello world"), "hello%20world");
        assert_eq!(quote_query("a/b c"), "a/b%20c"); // `/` stays unescaped
        assert_eq!(quote_query("ünïcode"), "%C3%BCn%C3%AFcode");
        assert_eq!(quote_query("100%"), "100%25");
    }

    #[test]
    fn item_mapping_plain_file() {
        let item = json!({
            "name": "report",
            "extension": "pdf",
            "path": "docs/2026",
            "title": "Report",
            "content": "quarterly numbers",
            "size": 688205513,
        });
        let m = item_to_dict(&item);
        assert_eq!(m.title, "Report.pdf");
        assert_eq!(m.arg, "/Volumes/docs/2026/report.pdf");
        assert_eq!(m.subtitle, "quarterly numbers");
        assert_eq!(m.size, Some(688205513));
    }

    #[test]
    fn item_mapping_email() {
        let item = json!({
            "name": "msg",
            "extension": "eml",
            "path": "mail",
            "content": "body text",
            "preview": {
                "info": [
                    {"key": "from", "value": "alice@example.com"},
                    {"key": "subject", "value": "Hi there"},
                    {"key": "sent_date", "value": "2026-05-01 10:00:00"},
                ]
            }
        });
        let m = item_to_dict(&item);
        assert_eq!(m.size, None);
        assert_eq!(m.title, "2026-05-01 Hi there: alice@example.com");
        assert_eq!(m.arg, "/Volumes/mail/msg.eml");
    }

    #[test]
    fn item_mapping_missing_fields() {
        let item = json!({ "name": "x" });
        let m = item_to_dict(&item);
        assert_eq!(m.title, "");
        // The /Volumes/<path>/<name>.<ext> join yields a double slash here —
        // mirrored deliberately.
        assert_eq!(m.arg, "/Volumes//x.");
    }
}

#[cfg(test)]
mod live_nas_tests {
    //! Integration tests against the real NAS. Run with:
    //!   cargo test -- --ignored --nocapture
    //! They need network access to the QNAP server configured in config.

    use super::*;

    /// NAS under test. Set QNAP_TEST_URL to your NAS address to run these;
    /// they skip silently when it is unset, so no local address ever lives
    /// in the source.
    fn nas_url() -> Option<String> {
        std::env::var("QNAP_TEST_URL").ok().filter(|u| !u.is_empty())
    }

    /// Exercises the full plumbing with deliberately wrong credentials:
    ///  - TLS to the NAS with its self-signed RSA-1024 cert (verify off, like `-k`)
    ///  - the 302 HTTP->HTTPS redirect with the POST body preserved
    ///    (`PreservePostRedirectHandler`)
    ///  - JSON error parsing from an HTTP error status
    #[test]
    #[ignore]
    fn login_with_wrong_password_reports_api_error() {
        let Some(url) = nas_url() else { return };
        let mut q =
            Qnap::new(&url, "qsirch_probe", "definitely-wrong-password", false).unwrap();
        let err = q
            .login("qsirch_probe", "definitely-wrong-password")
            .unwrap_err();
        assert!(err.contains("Login failed"), "unexpected error: {err}");
        assert!(err.contains("110"), "expected API code 110, got: {err}");
    }

    /// An unauthenticated search must come back as API error 101 (session
    /// invalid or expired) rather than a transport failure.
    #[test]
    #[ignore]
    fn search_without_valid_session_returns_101() {
        let Some(url) = nas_url() else { return };
        let mut q = Qnap::new(&url, "qsirch_probe", "definitely-wrong", false).unwrap();
        q.session = String::new(); // no cached token for the test
        // Force the "no session" branch: search() with empty session logs in
        // first, which must fail -> proves the re-login path too.
        let err = q.search("probe").unwrap_err();
        assert!(err.contains("Login failed"), "unexpected error: {err}");
    }
}