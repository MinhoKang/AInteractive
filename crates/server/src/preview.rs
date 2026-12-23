use crate::{Config, Error, INTERNAL, INVALID, Result, validation};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode, header},
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo},
};
use serde_json::Value;
use std::{
    collections::BTreeMap, env, fs, net::SocketAddr, process::Stdio, sync::Arc, time::Duration,
};
use tokio::{net::TcpListener, process::Command};

const DOWN: Error = Error(502, "개발 서버에서 응답을 받지 못했습니다.");
const START: Error = Error(503, "먼저 AInteractive 서버를 실행하세요.");
const BROWSER: Error = Error(
    503,
    "Chrome을 열 수 없습니다. AINTERACTIVE_CHROME 경로를 확인하세요.",
);

fn inspector(config: &Config) -> Result<String> {
    let dir = config.root.join("public/pkg");
    let asset = |name: &str| fs::read(dir.join(name)).map(|bytes| STANDARD.encode(bytes));
    let js = asset("inspector.js")?;
    let wasm = asset("inspector_bg.wasm")?;
    Ok(format!(
        r#"<script type="module" data-ainteractive>
import {{initSync, install}} from "data:text/javascript;base64,{js}";
if (window.parent !== window) {{
  initSync({{module: Uint8Array.from(atob("{wasm}"), c => c.charCodeAt(0))}});
  install("http://localhost:{}", []);
}}
</script>"#,
        config.ports.web
    ))
}

fn inject(mut html: String, script: &str) -> String {
    if !html.contains("data-ainteractive") {
        let lower = html.to_ascii_lowercase();
        let pos = lower
            .find("</head>")
            .or_else(|| lower.find("</body>"))
            .unwrap_or(html.len());
        html.insert_str(pos, script);
    }
    html
}

fn proxy(hosts: BTreeMap<String, String>, script: String) -> Router {
    // Preserve the original Host while routing the socket to a loopback address.
    let resolver = tower::service_fn(|_| async {
        Ok::<_, std::io::Error>(
            [
                SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 0)),
                SocketAddr::from(([127, 0, 0, 1], 0)),
            ]
            .into_iter(),
        )
    });
    let connector = HttpConnector::new_with_resolver(resolver);
    let client = Client::builder(TokioExecutor::new()).build::<_, Body>(connector);
    let hosts = Arc::new(hosts);
    let script = Arc::new(script);
    Router::new().fallback(move |mut req: Request| {
        let (client, hosts, script) = (client.clone(), hosts.clone(), script.clone());
        async move {
            let host = req
                .headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| hosts.get(v))
                .ok_or(Error(403, "등록된 개발 서버만 연결할 수 있습니다."))?;
            if req.method() == Method::CONNECT
                || req.uri().authority().is_some()
                || !req.uri().path().starts_with('/')
            {
                return Err(INVALID);
            }
            let target = format!("http://{host}{}", req.uri())
                .parse()
                .map_err(|_| INVALID)?;
            *req.uri_mut() = target;
            let frame = req.method() == Method::GET
                && req
                    .headers()
                    .get("sec-fetch-dest")
                    .is_some_and(|v| v == "iframe");
            if frame {
                let headers = req.headers_mut();
                headers.insert(
                    header::ACCEPT_ENCODING,
                    header::HeaderValue::from_static("identity"),
                );
                headers.remove(header::IF_NONE_MATCH);
                headers.remove(header::IF_MODIFIED_SINCE);
                headers.remove(header::RANGE);
            }
            let upgrade = if let Some(kind) = req.headers().get(header::UPGRADE) {
                if !kind.as_bytes().eq_ignore_ascii_case(b"websocket") {
                    return Err(INVALID);
                }
                Some(hyper::upgrade::on(&mut req))
            } else {
                None
            };
            let mut response = client.request(req).await.map_err(|_| DOWN)?;
            if response.status() == StatusCode::SWITCHING_PROTOCOLS {
                let downstream = upgrade.ok_or(DOWN)?;
                let upstream = hyper::upgrade::on(&mut response);
                tokio::spawn(async move {
                    if let Ok((browser, server)) = tokio::try_join!(downstream, upstream) {
                        let _ = tokio::io::copy_bidirectional(
                            &mut TokioIo::new(browser),
                            &mut TokioIo::new(server),
                        )
                        .await;
                    }
                });
            }
            let (mut parts, body) = response.into_parts();
            let mut body = Body::new(body);
            if frame
                && parts.status == StatusCode::OK
                && parts
                    .headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| {
                        s.split(';')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .eq_ignore_ascii_case("text/html")
                    })
                && parts
                    .headers
                    .get(header::CONTENT_ENCODING)
                    .is_none_or(|v| v == "identity")
            {
                let bytes = to_bytes(body, 8 * 1024 * 1024).await.map_err(|_| DOWN)?;
                let html = String::from_utf8(bytes.to_vec()).map_err(|_| DOWN)?;
                body = Body::from(inject(html, &script));
                for key in [
                    header::CONTENT_LENGTH,
                    header::TRANSFER_ENCODING,
                    header::ETAG,
                    header::LAST_MODIFIED,
                ] {
                    parts.headers.remove(key);
                }
                parts.headers.insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-store"),
                );
            }
            Ok(Response::from_parts(parts, body))
        }
    })
}

// One isolated browser session can switch between the registered projects.
pub async fn launch(
    config: &Config,
    projects: &Value,
    id: Option<&str>,
) -> Result<impl Future<Output = Result<()>> + use<>> {
    let list = projects.as_array().ok_or(INVALID)?;
    let mut hosts = BTreeMap::new();
    for project in list {
        let origin = project["origin"].as_str().ok_or(INVALID)?;
        validation::local_port(origin, config.ports)?;
        let host = origin.trim_start_matches("http://").to_owned();
        hosts.insert(host.clone(), host);
    }
    if hosts.is_empty() {
        return Err(Error(400, "먼저 AInteractive에 프로젝트를 등록하세요."));
    }
    let mut url = format!("http://localhost:{}", config.ports.web);
    let selected = id.or_else(|| (list.len() == 1).then(|| list[0]["id"].as_str()).flatten());
    if let Some(id) = selected {
        if !validation::valid_uuid(id) || !list.iter().any(|p| p["id"] == id) {
            return Err(Error(404, "프로젝트를 찾을 수 없습니다."));
        }
        url.push_str(&format!("/projects/{id}"));
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    if hosts
        .keys()
        .any(|host| host.ends_with(&format!(":{}", addr.port())))
    {
        return Err(Error(503, "프록시 포트가 겹칩니다. 다시 시도하세요."));
    }
    let rules = hosts
        .keys()
        .map(|host| format!("MAP {host} {addr}"))
        .collect::<Vec<_>>()
        .join(",");
    let router = proxy(hosts, inspector(config)?);
    let profile = tempfile::Builder::new()
        .prefix("ainteractive-chrome-")
        .tempdir()?;
    let exe = env::var_os("AINTERACTIVE_CHROME")
        .unwrap_or_else(|| "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
    let mut chrome = Command::new(exe)
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg(format!("--host-resolver-rules={rules}"))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-mode",
        ])
        .arg(format!("--app={url}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| BROWSER)?;
    Ok(async move {
        let _profile = profile;
        tokio::select! {
            result = axum::serve(listener, router) => {result?; Ok(())},
            status = chrome.wait() => if status?.success() {Ok(())} else {Err(BROWSER)},
        }
    })
}

// Use the running API without acquiring a second lock on its queue.
async fn projects(config: &Config) -> Result<Value> {
    let client = Client::builder(TokioExecutor::new()).build_http::<Body>();
    let uri = format!("http://127.0.0.1:{}/api/projects", config.ports.web)
        .parse()
        .map_err(|_| INTERNAL)?;
    let response = tokio::time::timeout(Duration::from_secs(5), client.get(uri))
        .await
        .map_err(|_| START)?
        .map_err(|_| START)?;
    if !response.status().is_success() {
        return Err(START);
    }
    let data = to_bytes(Body::new(response.into_body()), 2 * 1024 * 1024)
        .await
        .map_err(|_| START)?;
    serde_json::from_slice(&data).map_err(|_| START)
}

pub async fn serve_origin(config: &Config, origin: &str, upstream: &str) -> Result<()> {
    let port = validation::local_port(origin, config.ports)?;
    let target = format!("127.0.0.1:{upstream}");
    if validation::local_port(&format!("http://{target}"), config.ports)? == port {
        return Err(Error(
            400,
            "미리보기 포트와 개발 서버 포트를 다르게 지정하세요.",
        ));
    }
    let list = projects(config).await?;
    if !list
        .as_array()
        .is_some_and(|items| items.iter().any(|p| p["origin"] == origin))
    {
        return Err(Error(404, "먼저 AInteractive에 이 개발 주소를 등록하세요."));
    }
    let host = origin.trim_start_matches("http://").to_owned();
    let router = proxy(BTreeMap::from([(host, target.clone())]), inspector(config)?);
    let busy = |_| {
        Error(
            409,
            "미리보기 포트가 사용 중입니다. 개발 서버를 다른 포트에서 실행하세요.",
        )
    };
    let v4 = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(busy)?;
    if origin.starts_with("http://localhost:") {
        let v6 = TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port))
            .await
            .map_err(busy)?;
        println!("미리보기 {origin} → http://{target}");
        tokio::select! {
            r = axum::serve(v4, router.clone()) => r?,
            r = axum::serve(v6, router) => r?,
            _ = tokio::signal::ctrl_c() => (),
        }
    } else {
        println!("미리보기 {origin} → http://{target}");
        axum::serve(v4, router).await?;
    }
    Ok(())
}

pub async fn standalone(config: &Config) -> Result<()> {
    let projects = projects(config).await?;
    let run = launch(config, &projects, None).await?;
    println!("프로젝트 전용 Chrome 창을 열었습니다. 사용을 마치면 Chrome 창을 닫으세요.");
    tokio::select! {
        result = run => result,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    #[test]
    fn inserts_once_before_head_end() {
        let tag = "<script data-ainteractive></script>";
        let result = inject("<HEAD></HEAD><body></body>".into(), tag);
        assert_eq!(result, format!("<HEAD>{tag}</HEAD><body></body>"));
        assert_eq!(inject(result.clone(), tag), result);
    }

    #[tokio::test]
    async fn only_registered_authority_and_frame_html_are_modified() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = upstream.local_addr().unwrap().to_string();
        let app = Router::new().fallback(|| async {
            (
                [
                    (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                    (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'self'"),
                ],
                "<head></head>",
            )
        });
        let task = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
        let router = proxy(
            BTreeMap::from([(host.clone(), host.clone())]),
            "test".into(),
        );
        for (authority, dest, status, content) in [
            ("localhost:4310", "iframe", 403, ""),
            (&host[..], "iframe", 200, "<head>test</head>"),
            (&host[..], "document", 200, "<head></head>"),
        ] {
            let req = Request::builder()
                .uri("/path?foo=bar")
                .header("host", authority)
                .header("sec-fetch-dest", dest)
                .body(Body::empty())
                .unwrap();
            let res = router.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), status);
            if status == 200 {
                assert_eq!(
                    res.headers()[header::CONTENT_SECURITY_POLICY],
                    "frame-ancestors 'self'"
                );
                assert_eq!(to_bytes(res.into_body(), 128).await.unwrap(), content);
            }
        }
        task.abort();
    }
}
