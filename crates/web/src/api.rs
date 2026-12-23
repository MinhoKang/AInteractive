use crate::{dom::window, model::Annotation};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AbortSignal, Headers, RequestCredentials, RequestInit, RequestMode, RequestRedirect, Response,
};

const NETWORK: &str = "로컬 API에 연결할 수 없습니다. 서버 상태를 확인해 주세요.";
pub const INVALID: &str = "로컬 서버가 응답하지 않습니다. 잠시 후 다시 시도해 주세요.";

#[derive(Deserialize)]
pub struct Health {
    pub codex: bool,
    pub herdr: bool,
    csrf: String,
}

pub fn encode(id: &str) -> String {
    js_sys::encode_uri_component(id).into()
}
pub fn project(id: &str) -> String {
    format!("/projects/{}", encode(id))
}
pub fn comments_path(id: &str) -> String {
    format!("{}/annotations", project(id))
}

async fn request<T: DeserializeOwned>(path: &str, init: &RequestInit) -> Result<T, String> {
    init.set_signal(Some(&AbortSignal::timeout_with_u32(15000)));
    init.set_redirect(RequestRedirect::Error);
    let response: Response =
        JsFuture::from(window().fetch_with_str_and_init(&format!("/api{path}"), init))
            .await
            .map_err(|_| NETWORK)?
            .unchecked_into();
    let text = JsFuture::from(response.text().map_err(|_| INVALID)?)
        .await
        .map_err(|_| NETWORK)?
        .as_string()
        .ok_or(INVALID)?;
    if !response.ok() {
        let error = serde_json::from_str::<Value>(&text).unwrap_or_default();
        return Err(error["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(INVALID)
            .to_owned());
    }
    serde_json::from_str(&text).map_err(|_| INVALID.to_owned())
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let init = RequestInit::new();
    if let Ok(val) = request(path, &init).await {
        return Ok(val);
    }
    request(path, &init).await
}

pub async fn get_once<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let init = RequestInit::new();
    request(path, &init).await
}

pub async fn save<T: DeserializeOwned>(
    path: &str,
    method: &str,
    body: Option<Value>,
) -> Result<T, String> {
    let health: Health = get("/health").await?;
    let init = RequestInit::new();
    init.set_method(method);
    let headers = Headers::new().map_err(|_| NETWORK)?;
    headers
        .set("X-CSRF-Token", &health.csrf)
        .map_err(|_| INVALID)?;
    if let Some(value) = body {
        headers
            .set("Content-Type", "application/json")
            .map_err(|_| NETWORK)?;
        init.set_body_opt_str(Some(&value.to_string()));
    }
    init.set_headers_headers(&headers);
    request(path, &init).await
}

pub async fn comments(id: &str) -> Result<Vec<Annotation>, String> {
    let mut items: Vec<Annotation> = get(&comments_path(id)).await?;
    items.retain(|a| a.project_id == id);
    if items
        .iter()
        .any(|a| a.id.is_empty() || a.id == "." || a.id == "..")
    {
        return Err(INVALID.into());
    }
    items.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    Ok(items)
}

pub async fn reachable(origin: &str) -> bool {
    let init = RequestInit::new();
    init.set_method("HEAD");
    init.set_mode(RequestMode::NoCors);
    init.set_credentials(RequestCredentials::Omit);
    init.set_redirect(RequestRedirect::Error);
    init.set_signal(Some(&AbortSignal::timeout_with_u32(3000)));
    JsFuture::from(window().fetch_with_str_and_init(origin, &init))
        .await
        .is_ok()
}
