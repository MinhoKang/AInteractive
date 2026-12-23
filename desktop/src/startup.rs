use reqwest::blocking::Client;
use serde_json::Value;
use std::{
    env, fs,
    io::Read,
    net::{Ipv4Addr, TcpStream},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const HOME: &str = "http://localhost:4310";
const PREVIEW: &str = "http://localhost:5173";
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &(Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_millis(150),
    )
    .is_ok()
}

fn ensure<T>(
    port: u16,
    mut probe: impl FnMut() -> Option<T>,
    start: impl FnOnce() -> bool,
) -> Option<T> {
    if !listening(port) && !start() && !listening(port) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Some(result) = probe() {
            return Some(result);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(250));
    }
}

// Finder does not inherit the interactive shell's PATH. Keep commands and cwd
// local to this checkout, never execute a command or path supplied by the API.
fn start(cwd: &Path, name: &str, args: &[&str]) -> bool {
    let Some(home) = env::home_dir() else {
        return false;
    };
    let bin = home.join(".local/bin");
    let mut path = format!(
        "{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        bin.display()
    );
    if let Ok(version) = fs::read_to_string(cwd.join(".nvmrc")) {
        let version = version.trim().trim_start_matches('v');
        if !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            path = format!(
                "{}/.nvm/versions/node/v{version}/bin:{path}",
                home.display()
            );
        }
    }
    Command::new(bin.join("hc"))
        .args([
            "run",
            "--bg",
            "--no-parent",
            "--no-notify",
            "--name",
            name,
            "--cwd",
        ])
        .arg(cwd)
        .args([
            "--",
            "/usr/bin/env",
            &format!("PATH={path}"),
            "GOMAXPROCS=1",
            "RAYON_NUM_THREADS=1",
            "UV_THREADPOOL_SIZE=1",
            "/usr/bin/nice",
            "-n",
            "10",
        ])
        .args(args)
        .status()
        .is_ok_and(|s| s.success())
}

fn html_contains(client: &Client, url: &str, marker: &str) -> Option<()> {
    let mut html = String::new();
    client
        .get(url)
        .header("Sec-Fetch-Dest", "iframe")
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .take(8192)
        .read_to_string(&mut html)
        .ok()?;
    html.contains(marker).then_some(())
}

fn registered(projects: &[Value], dir: &Path) -> bool {
    projects
        .iter()
        .any(|p| p["origin"] == PREVIEW && p["root"].as_str().map(Path::new) == Some(dir))
}

pub fn workspace() -> Result<tauri::Url, &'static str> {
    let root = Path::new(ROOT).parent().unwrap();
    let nowz = root.with_file_name("nowz-new");
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| "api")?;
    let projects: Vec<Value> = ensure(
        4310,
        || {
            client
                .get(format!("{HOME}/api/projects"))
                .send()
                .ok()?
                .error_for_status()
                .ok()?
                .json()
                .ok()
        },
        || !listening(4311) && start(root, "rs-app", &["target/debug/ai-server"]),
    )
    .ok_or("api")?;

    if registered(&projects, &nowz) {
        ensure(
            5174,
            || html_contains(&client, "http://127.0.0.1:5174/", "<title>nowz</title>"),
            || {
                start(
                    &nowz,
                    "nowz-dev-5174",
                    &[
                        "yarn",
                        "dev",
                        "--host",
                        "127.0.0.1",
                        "--port",
                        "5174",
                        "--strictPort",
                    ],
                )
            },
        )
        .ok_or("dev")?;
        ensure(
            5173,
            || html_contains(&client, PREVIEW, "data-ainteractive"),
            || {
                start(
                    root,
                    "nowz-proxy-5173",
                    &["target/debug/ai-server", "proxy", PREVIEW, "5174"],
                )
            },
        )
        .ok_or("proxy")?;
    }

    let mut url = HOME.parse::<tauri::Url>().map_err(|_| "api")?;
    if let [project] = projects.as_slice()
        && let Some(id) = project["id"].as_str()
        && id.len() == 36
        && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
    {
        url.set_path(&format!("/projects/{id}"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;

    #[test]
    fn starts_once_then_reuses_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut server = None;
        let mut probes = 0;
        let ready = ensure(
            port,
            || {
                probes += 1;
                (probes == 2).then_some(())
            },
            || {
                server = Some(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap());
                true
            },
        );
        assert_eq!(ready, Some(()));
        assert_eq!(
            ensure(port, || Some(42), || panic!("duplicate launch")),
            Some(42)
        );
    }

    #[test]
    fn only_matching_checkout_and_origin_start_nowz() {
        let dir = Path::new("/test/nowz-new");
        assert!(registered(&[json!({"root":dir,"origin":PREVIEW})], dir));
        assert!(!registered(
            &[
                json!({"root":"/other","origin":PREVIEW}),
                json!({"root":dir,"origin":"http://localhost:3000"})
            ],
            dir
        ));
    }
}
