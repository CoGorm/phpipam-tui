//! Read-only guarantee, end to end: run every `phpipam` command against a recording mock of the
//! phpIPAM API and check that nothing but reads, the sign-in POST and the token DELETE ever goes
//! over the wire.
//!
//! The expectations here are written out independently of `src/readonly.rs`, so a change to
//! the allowlist in the code also has to be made here on purpose.

use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Output},
    sync::{Arc, Mutex},
    thread,
};

const APP: &str = "tui";

fn fixture(name: &str) -> String {
    fs::read_to_string(format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// What the mock answers for a request, by method and path under `/api/{app}/`.
fn respond(method: &str, path: &str) -> (u16, String) {
    let ok = |name: &str| (200, fixture(name));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    match (method, segs.as_slice()) {
        ("POST", ["user"]) => ok("login_ok"),
        ("DELETE", ["user"]) => ok("logout"),
        ("GET", ["sections"]) => ok("sections"),
        ("GET", ["sections", id]) if digits(id) => ok("section_3"),
        ("GET", ["subnets"]) => ok("subnets"),
        ("GET", ["subnets", id]) if digits(id) => ok("subnet_11"),
        ("GET", ["folders"]) => ok("folders"),
        ("GET", ["vlan"]) => ok("vlans"),
        ("GET", ["tools", "locations"]) => ok("locations"),
        ("GET", ["tools", "locations", id]) if digits(id) => ok("location_1"),
        ("GET", ["addresses"]) => ok("addresses"),
        ("GET", ["addresses", "tags"]) => ok("tags"),
        ("GET", ["addresses", "search", "10.10.1.10"]) => ok("search_hit"),
        ("GET", ["addresses", "search", _]) => (404, fixture("search_miss")),
        _ => (400, r#"{"code":400,"success":false,"message":"mock: unexpected request"}"#.to_owned()),
    }
}

/// A mock phpIPAM that records every request line it receives.
struct Mock {
    url: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
}

fn start_mock() -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            // Drain headers (the CLI never sends a body).
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let target = parts.next().unwrap_or_default().to_owned();
            log.lock().unwrap().push((method.clone(), target.clone()));

            let prefix = format!("/api/{APP}/");
            let (status, body) = match target.strip_prefix(&prefix) {
                Some(path) => respond(&method, path),
                None => (404, "not found".to_owned()),
            };
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    Mock { url, seen }
}

/// Run the CLI with its config, data and cache dirs inside `home`.
fn phpipam(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_phpipam"))
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("PHPIPAM_PASSWORD", "secret")
        .env_remove("PHPIPAM_SERVER")
        .env_remove("PHPIPAM_SITE")
        .output()
        .unwrap()
}

fn ok(home: &Path, args: &[&str]) -> String {
    let out = phpipam(home, args);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "phpipam {} failed:\nstdout: {stdout}\nstderr: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

#[test]
fn every_command_only_reads() {
    let mock = start_mock();
    let home = tempfile::tempdir().unwrap();
    let h = home.path();

    ok(h, &["login", "lab", "--url", &mock.url, "--app-id", APP, "--user", "admin"]);
    ok(h, &["servers", "list"]);
    // `ip find` without a cache looks subnets, sections and locations up on the API.
    ok(h, &["ip", "find", "10.10.1.10"]);
    ok(h, &["ip", "find", "10.99.99.99", "--json"]);
    ok(h, &["cache", "sync"]);
    ok(h, &["servers", "list", "--json"]);
    ok(h, &["locations", "list"]);
    ok(h, &["locations", "list", "--json"]);
    ok(h, &["subnets", "list"]);
    ok(h, &["subnets", "list", "--section", "Datacenter", "--location", "Amsterdam DC", "--json"]);
    ok(h, &["ip", "find", "10.10.1.10", "--json"]);
    // Without a terminal the TUI refuses to start, before any request. With one, it makes no
    // requests of its own: it signs in and syncs through the same code as `login` and
    // `cache sync` above (src/sync.rs). dev/phpipam/readonly-check.sh drives it in a real
    // terminal against a real phpIPAM.
    let before = mock.seen.lock().unwrap().len();
    let out = phpipam(h, &["tui"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("needs a terminal"));
    assert_eq!(mock.seen.lock().unwrap().len(), before, "the TUI sent requests without a terminal");
    ok(h, &["logout"]);
    ok(h, &["login", "lab"]);
    ok(h, &["logout", "--revoke"]);

    let seen = mock.seen.lock().unwrap().clone();
    assert!(!seen.is_empty());

    let reads: BTreeSet<&str> = [
        "/api/tui/sections/",
        "/api/tui/subnets/",
        "/api/tui/folders/",
        "/api/tui/vlan/",
        "/api/tui/tools/locations/",
        "/api/tui/addresses/",
        "/api/tui/addresses/tags/",
        "/api/tui/addresses/search/10.10.1.10/",
        "/api/tui/addresses/search/10.99.99.99/",
    ]
    .into();
    for (method, target) in &seen {
        let fine = match method.as_str() {
            "GET" => {
                reads.contains(target.as_str())
                    || is_id_read(target, "/api/tui/subnets/")
                    || is_id_read(target, "/api/tui/sections/")
                    || is_id_read(target, "/api/tui/tools/locations/")
            }
            "POST" | "DELETE" => target == "/api/tui/user/",
            _ => false,
        };
        assert!(fine, "phpipam sent {method} {target}, which is not a read\nall requests: {seen:#?}");
    }

    // Both sign-in and revoke were exercised, and nothing else wrote.
    let writes: Vec<_> = seen.iter().filter(|(m, _)| m != "GET").collect();
    assert_eq!(
        writes,
        [
            &("POST".to_owned(), "/api/tui/user/".to_owned()),
            &("POST".to_owned(), "/api/tui/user/".to_owned()),
            &("DELETE".to_owned(), "/api/tui/user/".to_owned()),
        ]
    );
}

fn is_id_read(target: &str, prefix: &str) -> bool {
    target
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix('/'))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// The guard sits below every command: only `src/api.rs` may touch the HTTP library, and it
/// makes requests in exactly one place, right after the read-only check.
#[test]
fn http_calls_only_go_through_the_guard() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs(&src, &mut files);
    assert!(files.len() > 3);
    for f in &files {
        let text = fs::read_to_string(f).unwrap();
        if f.ends_with("api.rs") {
            assert_eq!(text.matches("self.agent.").count(), 1, "api.rs must send requests from one place only");
            let send = &text[text.find("fn send(").expect("api.rs has fn send")..];
            let body = &send[..send.find("\n    }\n").unwrap()];
            assert!(body.contains("readonly::check(method, path)?;"), "send must check before sending");
            assert!(body.find("readonly::check").unwrap() < body.find("self.agent.").unwrap());
        } else {
            for needle in ["ureq", "reqwest", "TcpStream", "hyper::"] {
                assert!(!text.contains(needle), "{} uses {needle}; HTTP must go through api::Client", f.display());
            }
        }
    }
}

fn collect_rs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            collect_rs(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}
