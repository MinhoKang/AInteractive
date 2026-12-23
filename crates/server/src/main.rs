mod app;
mod dispatch;
mod preview;
mod resource;
mod store;
mod validation;

use std::{
    env,
    fs::File,
    io::Read,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
};
use tokio::net::TcpListener;

#[derive(Debug, Clone, Copy)]
struct Error(u16, &'static str);
const INTERNAL: Error = Error(500, "서버에서 처리할 수 없습니다.");
const INVALID: Error = Error(400, "입력 정보를 확인하세요.");
type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        INTERNAL
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        INTERNAL
    }
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[derive(Clone, Copy)]
struct Ports {
    api: u16,
    web: u16,
}
struct Config {
    ports: Ports,
    home: PathBuf,
    root: PathBuf,
    cli: PathBuf,
}

impl Config {
    fn load() -> Result<Self> {
        let bad_port = Error(500, "서버 포트를 확인하세요.");
        let port = |name, default| match env::var(name) {
            Ok(s) => s.parse::<u16>().ok().filter(|p| *p >= 1024).ok_or(bad_port),
            Err(env::VarError::NotPresent) => Ok(default),
            _ => Err(bad_port),
        };
        let ports = Ports {
            api: port("AINTERACTIVE_PORT", 4311)?,
            web: port("AINTERACTIVE_WEB_PORT", 4310)?,
        };
        if ports.web == ports.api {
            return Err(bad_port);
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        let home = match env::var_os("AINTERACTIVE_HOME").filter(|s| !s.is_empty()) {
            Some(s) => std::path::absolute(s)?,
            None => env::home_dir().ok_or(INTERNAL)?.join(".ainteractive"),
        };
        let cli = match env::var_os("AINTERACTIVE_CLI") {
            Some(s) => PathBuf::from(s),
            None => env::current_exe()?.with_file_name("ai"),
        };
        if !cli.is_absolute()
            || [&root, &home, &cli]
                .iter()
                .any(|p| p.to_str().is_none_or(|s| s.contains(['\r', '\n'])))
        {
            return Err(Error(500, "로컬 서버와 CLI의 절대 경로를 확인하세요."));
        }
        Ok(Self {
            ports,
            root,
            home,
            cli,
        })
    }
}

async fn serve() -> Result<()> {
    let config = Config::load()?;
    match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => (),
        [cmd] if cmd == "preview" => return preview::standalone(&config).await,
        [cmd, origin, port] if cmd == "proxy" => {
            return preview::serve_origin(&config, origin, port).await;
        }
        _ => {
            return Err(Error(
                400,
                "사용법: ai-server [preview | proxy http://localhost:5173 5174]",
            ));
        }
    }
    let ports = config.ports;
    let api = TcpListener::bind((Ipv4Addr::LOCALHOST, ports.api)).await?;
    let web = TcpListener::bind((Ipv4Addr::LOCALHOST, ports.web)).await?;
    let app = app::App::new(config)?;
    let api_router = app
        .router(false)
        .into_make_service_with_connect_info::<SocketAddr>();
    let web_router = app
        .router(true)
        .into_make_service_with_connect_info::<SocketAddr>();
    println!(
        "로컬 API를 시작했습니다. http://127.0.0.1:{}\n웹앱을 시작했습니다. http://localhost:{}",
        ports.api, ports.web
    );
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = terminate.recv() => (),
        _ = tokio::signal::ctrl_c() => (),
        result = axum::serve(api, api_router) => result?,
        result = axum::serve(web, web_router) => result?,
        result = app.drain() => result?,
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match serve().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", e.1);
            ExitCode::FAILURE
        }
    }
}
