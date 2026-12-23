use super::Delivery;
use crate::{INTERNAL, Result};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

// Fragmented frames and unrelated notifications share the same deadline.
struct LocalStream(UnixStream, Instant);
impl LocalStream {
    fn remaining(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}
impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.remaining()?))?;
        self.0.read(buf)
    }
}
impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.remaining()?))?;
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn request(ws: &mut WebSocket<LocalStream>, id: u8, method: &str, params: Value) -> Result<Value> {
    ws.send(Message::text(
        json!({"id":id,"method":method,"params":params}).to_string(),
    ))
    .map_err(|_| INTERNAL)?;
    loop {
        ws.get_ref().remaining()?;
        let text = match ws.read().map_err(|_| INTERNAL)? {
            Message::Text(text) => text,
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return Err(INTERNAL),
        };
        let mut reply: Value = serde_json::from_str(&text).map_err(|_| INTERNAL)?;
        if reply["id"].is_null() && reply["method"].is_string() {
            continue;
        }
        if reply["id"] != id
            || !reply["method"].is_null()
            || !reply["error"].is_null()
            || !reply["result"].is_object()
        {
            return Err(INTERNAL);
        }
        return Ok(reply["result"].take());
    }
}

fn start(socket: UnixStream, thread: &str, message: &str, choice: &Value) -> Result<Delivery> {
    let stream = LocalStream(socket, Instant::now() + Duration::from_secs(30));
    let (mut ws, _) = tungstenite::client("ws://localhost:0/", stream).map_err(|_| INTERNAL)?;
    let init = request(
        &mut ws,
        1,
        "initialize",
        json!({"clientInfo":{"name":"ainteractive","version":"2"}}),
    )?;
    let agent = init["userAgent"].as_str().ok_or(INTERNAL)?;
    let version = regex::Regex::new(
        r"^(?:codex-tui|Codex Desktop)/0\.([1-9][0-9]*)\.(?:0|[1-9][0-9]*) [^\r\n]+$",
    )
    .map_err(|_| INTERNAL)?;
    if version
        .captures(agent)
        .and_then(|c| c[1].parse::<u64>().ok())
        .is_none_or(|minor| minor < 179)
    {
        return Err(INTERNAL);
    }
    ws.send(Message::text(r#"{"method":"initialized"}"#))
        .map_err(|_| INTERNAL)?;
    let resumed = request(
        &mut ws,
        2,
        "thread/resume",
        json!({"threadId":thread,"excludeTurns":true}),
    )?;
    let current = &resumed["thread"];
    if current["id"] != thread || current["ephemeral"] == true {
        return Err(INTERNAL);
    }
    match current["status"]["type"].as_str() {
        Some("idle") => (),
        Some("active") => return Ok(Delivery::Busy),
        _ => return Err(INTERNAL),
    }
    let mut params = json!({"threadId":thread, "input":[{"type":"text","text":message}]});
    for field in ["model", "effort"] {
        if choice[field] != "" {
            params[field] = choice[field].clone();
        }
    }
    let result = request(&mut ws, 3, "turn/start", params)?;
    if result["turn"]["id"].as_str().is_none_or(str::is_empty)
        || result.get("threadId").is_some_and(|id| id != thread)
        || matches!(
            result["turn"]["status"].as_str(),
            Some("failed" | "interrupted")
        )
    {
        return Err(INTERNAL);
    }
    let _ = ws.close(None);
    Ok(Delivery::Queued)
}

pub async fn send(thread: &str, message: &str, choice: &Value) -> Result<Delivery> {
    let path = std::env::home_dir()
        .ok_or(INTERNAL)?
        .join(".codex/app-server-control/app-server-control.sock")
        .canonicalize()?;
    let socket = path.metadata()?;
    let parent = path.parent().ok_or(INTERNAL)?.metadata()?;
    if !socket.file_type().is_socket()
        || [socket, parent]
            .iter()
            .any(|m| m.uid() != unsafe { libc::getuid() } || m.mode() & 0o077 != 0)
    {
        return Err(INTERNAL);
    }
    let stream = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::UnixStream::connect(path),
    )
    .await
    .map_err(|_| INTERNAL)??
    .into_std()?;
    stream.set_nonblocking(false)?;
    let (thread, message, choice) = (thread.to_owned(), message.to_owned(), choice.clone());
    tokio::task::spawn_blocking(move || start(stream, &thread, &message, &choice))
        .await
        .map_err(|_| INTERNAL)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumes_only_the_selected_idle_thread_and_never_retries_a_turn() {
        for (id, status, ack) in [
            ("other", "idle", true),
            ("selected", "active", true),
            ("selected", "idle", false),
            ("selected", "idle", true),
        ] {
            let (client, server) = UnixStream::pair().unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let peer = std::thread::spawn(move || {
                let mut ws = tungstenite::accept(server).unwrap();
                let read = |ws: &mut WebSocket<UnixStream>| -> Value {
                    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
                };
                assert_eq!(read(&mut ws)["method"], "initialize");
                ws.send(Message::text(
                    json!({"id":1,"result":{"userAgent":"Codex Desktop/0.180.0 fixture"}})
                        .to_string(),
                ))
                .unwrap();
                assert_eq!(read(&mut ws)["method"], "initialized");
                assert_eq!(
                    read(&mut ws),
                    json!({"id":2,"method":"thread/resume","params":{"threadId":"selected","excludeTurns":true}})
                );
                ws.send(Message::text(
                    json!({"id":2,"result":{"thread":{"id":id,"status":{"type":status}}}})
                        .to_string(),
                ))
                .unwrap();
                if status == "idle" && id == "selected" {
                    assert_eq!(
                        read(&mut ws),
                        json!({"id":3,"method":"turn/start","params":{
                        "threadId":"selected","model":"gpt-5","effort":"high","input":[{"type":"text","text":"작업"}]}})
                    );
                    if !ack {
                        return;
                    }
                    ws.send(Message::text(
                        json!({"id":3,"result":{"turn":{"id":"turn"}}}).to_string(),
                    ))
                    .unwrap();
                }
                assert!(!matches!(ws.read(), Ok(Message::Text(_))));
            });
            let outcome = start(
                client,
                "selected",
                "작업",
                &json!({"model":"gpt-5","effort":"high"}),
            );
            peer.join().unwrap();
            if id != "selected" || !ack {
                assert!(outcome.is_err());
            } else if status == "active" {
                assert!(matches!(outcome, Ok(Delivery::Busy)));
            } else {
                assert!(matches!(outcome, Ok(Delivery::Queued)));
            }
        }
    }
}
