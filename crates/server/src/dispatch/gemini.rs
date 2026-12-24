use super::*;
#[path = "../../../agy.rs"]
mod agy;
use tokio::io::AsyncWriteExt;

pub(super) async fn send(
    thread: &str,
    message: &str,
    model: &str,
    notice: bool,
) -> Result<Delivery> {
    let mut cmd = Command::new(agy::find_agy_binary().ok_or(INTERNAL)?);
    cmd.args([
        "--conversation",
        thread,
        "--model",
        model,
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--sandbox",
        "--disable-slash-commands",
        "--print-timeout",
        "60s",
        "--settings",
        include_str!("../../../../integrations/agy-deny-tools.json"),
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let mut input = child.stdin.take().ok_or(INTERNAL)?;
    let output = child.stdout.take().ok_or(INTERNAL)?;
    let payload = json!({"event":"user","message":{"content":message}});
    let write = async move { input.write_all(format!("{payload}\n").as_bytes()).await };
    let (status, (), bytes) = timeout(Duration::from_secs(70), async {
        tokio::try_join!(child.wait(), write, capture(output))
    })
    .await
    .map_err(|_| INTERNAL)??;
    if !status.success() {
        return Err(INTERNAL);
    }
    response(&bytes, thread, model, notice)
}

fn response(bytes: &[u8], thread: &str, model: &str, notice: bool) -> Result<Delivery> {
    let mut initialized = false;
    let mut result = None;
    for event in serde_json::Deserializer::from_slice(bytes).into_iter::<Value>() {
        let event = event.map_err(|_| INTERNAL)?;
        if result.is_some() || event.get("conversation_id").is_some_and(|id| id != thread) {
            return Err(INTERNAL);
        }
        match event["event"].as_str() {
            Some("init")
                if !initialized
                    && event["init"].is_object()
                    && event["init"].get("model").is_none_or(|m| m == model) =>
            {
                initialized = true
            }
            Some("step_update")
                if initialized
                    && event["step_update"]
                        .get("conversation_id")
                        .is_none_or(|id| id == thread)
                    && matches!(
                        event["step_update"]["step_type"].as_str(),
                        Some("user_input" | "agent_response" | "thinking" | "finish")
                    ) =>
            {
                ()
            }
            Some("result") if initialized => result = Some(event["result"].clone()),
            _ => return Err(INTERNAL),
        }
    }
    let result = result.ok_or(INTERNAL)?;
    if result["conversation_id"] != thread
        || result["status"] != "SUCCESS"
        || !result["error"].is_null()
        || result.get("model").is_some_and(|m| m != model)
    {
        return Err(INTERNAL);
    }
    for key in ["tool_calls", "toolCalls", "tools_used", "toolsUsed"] {
        if !result[key].is_null() && !result[key].as_array().is_some_and(Vec::is_empty) {
            return Err(INTERNAL);
        }
    }
    match result["response"].as_str().map(str::trim) {
        Some("DELEGATE") if !notice => Ok(Delivery::Delegate),
        Some(text) if notice && !text.is_empty() => Ok(Delivery::Queued),
        _ => Err(INTERNAL),
    }
}

#[test]
fn only_delegate_on_explicit_confirmation_from_the_selected_conversation() {
    let check = |result: Value, notice| {
        let init =
            json!({"event":"init","conversation_id":"selected","init":{"model":"gemini-test"}});
        let event = json!({"event":"result","result":result});
        response(
            format!("{init}\n{event}\n").as_bytes(),
            "selected",
            "gemini-test",
            notice,
        )
    };
    let ok = json!({"conversation_id":"selected","status":"SUCCESS","response":"DELEGATE"});
    assert!(matches!(check(ok.clone(), false), Ok(Delivery::Delegate)));
    for (key, bad) in [
        ("conversation_id", json!("wrong")),
        ("model", json!("gemini-other")),
        ("status", json!("ERROR")),
        ("response", json!("unknown")),
        ("tool_calls", json!(["command"])),
    ] {
        let mut invalid = ok.clone();
        invalid[key] = bad;
        assert!(check(invalid, false).is_err());
    }
    assert!(matches!(check(ok, true), Ok(Delivery::Queued)));
}
