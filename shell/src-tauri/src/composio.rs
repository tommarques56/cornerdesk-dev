//! Composio (Settings → Connectors): Gmail, Notion and Drive brought into the search. The API key stays in
//! settings.json on this computer; content is fetched through Composio's proxy execute (Composio injects the
//! credentials, they never pass through this code) and written as plain-text files under the connectors folder,
//! which the indexer reads like any other folder. The endpoints are Composio's REST API v3.1:
//! `POST /connected_accounts/link` starts a sign-in, `GET /connected_accounts` lists the connections,
//! `POST /tools/execute/proxy` calls Gmail's or Notion's API as the connected account.

use serde_json::{json, Value};
use std::path::Path;

const BASE: &str = "https://backend.composio.dev/api/v3.1";
/// The user the connections are made under, stable for this computer.
const USER: &str = "cornerdesk-local";

/// One request with the key; a failure comes back as the API's own message.
async fn request(method: reqwest::Method, path: &str, key: &str, body: Option<Value>) -> Result<Value, String> {
    let mut request = reqwest::Client::new().request(method, format!("{BASE}{path}")).header("x-api-key", key);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.map_err(|error| format!("Composio can't be reached: {error}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        let message = value.pointer("/error/message").and_then(Value::as_str).unwrap_or(text.trim());
        return Err(format!("Composio ({status}): {message}"));
    }
    Ok(value)
}

/// A list endpoint's items, whether they come as an array or under "items".
fn items(value: Value) -> Vec<Value> {
    if let Some(items) = value.get("items").and_then(Value::as_array) {
        return items.clone();
    }
    value.as_array().cloned().unwrap_or_default()
}

/// The project's auth configs, for the picker: one per toolkit (Gmail, Notion, …).
pub async fn auth_configs(key: &str) -> Result<Vec<Value>, String> {
    Ok(items(request(reqwest::Method::GET, "/auth_configs?limit=100", key, None).await?)
        .iter().map(|config| json!({
            "id": field(config, &["id", "auth_config_id", "nanoid"]),
            "name": field(config, &["name"]),
            "toolkit": config.pointer("/toolkit/slug").and_then(Value::as_str)
                .or_else(|| config.get("toolkit_slug").and_then(Value::as_str)).unwrap_or(""),
        })).collect())
}

/// The connections under this user, for the status and the sync.
pub async fn accounts(key: &str) -> Result<Vec<Value>, String> {
    Ok(items(request(reqwest::Method::GET, &format!("/connected_accounts?user_id={USER}&limit=100"), key, None).await?)
        .iter().map(account_view).collect())
}

/// The fields a connection is shown and used by: id, toolkit slug, status.
pub fn account_view(account: &Value) -> Value {
    let (id, toolkit, status) = account_fields(account);
    json!({"id": id, "toolkit": toolkit, "status": status})
}

/// A connection's id, toolkit slug and status, from whichever shape the API returns.
pub fn account_fields(account: &Value) -> (String, String, String) {
    let id = field(account, &["id", "nanoid"]).or_else(|| account.pointer("/connectedAccount/id").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    let toolkit = account.pointer("/toolkit/slug").and_then(Value::as_str)
        .or_else(|| account.get("toolkit_slug").and_then(Value::as_str)).unwrap_or("").to_string();
    let status = account.get("status").and_then(Value::as_str).unwrap_or("").to_string();
    (id, toolkit, status)
}

/// The first of `names` the object has as a string.
fn field(object: &Value, names: &[&str]) -> Option<String> {
    names.iter().filter_map(|name| object.get(*name).and_then(Value::as_str)).next().map(str::to_string)
}

/// Starts a connection and returns the URL the person signs in at.
pub async fn connect(key: &str, auth_config_id: &str) -> Result<String, String> {
    let value = request(reqwest::Method::POST, "/connected_accounts/link", key,
        Some(json!({"auth_config_id": auth_config_id, "user_id": USER, "alias": "cornerdesk"}))).await?;
    for path in ["/redirect_url", "/url", "/link_url", "/link/redirect_url", "/data/redirect_url"] {
        if let Some(url) = value.pointer(path).and_then(Value::as_str) {
            return Ok(url.to_string());
        }
    }
    Err(format!("Composio didn't return a sign-in link: {value}"))
}

pub async fn disconnect(key: &str, id: &str) -> Result<(), String> {
    request(reqwest::Method::DELETE, &format!("/connected_accounts/{id}"), key, None).await?;
    Ok(())
}

/// A request through a connection (Composio injects the credentials); the API's answer comes back as-is.
async fn proxy(key: &str, connected_account_id: &str, endpoint: &str, method: &str,
                headers: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
    let value = request(reqwest::Method::POST, "/tools/execute/proxy", key, Some(json!({
        "endpoint": endpoint,
        "method": method,
        "connectedAccountId": connected_account_id,
        "body": body,
        "parameters": headers.iter().map(|(name, value)| json!({"name": name, "value": value, "type": "header"}))
            .collect::<Vec<_>>(),
    }))).await?;
    Ok(value.get("data").cloned().unwrap_or(value))
}

/// Gmail's newest messages, as text files under `out`.
pub async fn sync_gmail(key: &str, account: &str, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    let list = proxy(key, account, "https://gmail.googleapis.com/gmail/v1/users/me/messages?maxResults=25",
        "GET", &[], None).await?;
    let ids = list.pointer("/messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut written = 0;
    for id in ids.iter().filter_map(|message| message.get("id").and_then(Value::as_str)) {
        let message = proxy(key, account,
            &format!("https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}?format=full"), "GET", &[], None).await?;
        let payload = &message["payload"];
        let header = |name: &str| -> String {
            payload.pointer("/headers").and_then(Value::as_array).and_then(|headers| headers.iter()
                .find(|header| header.get("name").and_then(Value::as_str)
                    .is_some_and(|shown| shown.eq_ignore_ascii_case(name)))
                .and_then(|header| header.get("value").and_then(Value::as_str))
                .map(str::to_string)).unwrap_or_default()
        };
        let body = find_body(payload);
        let body = if body.trim().is_empty() {
            strip_tags(&decode_body(payload.pointer("/body/data").and_then(Value::as_str).unwrap_or_default()))
        } else {
            body
        };
        if body.trim().is_empty() {
            continue;
        }
        let text = format!("From: {}\nSubject: {}\nDate: {}\n\n{}", header("From"), header("Subject"), header("Date"), body);
        std::fs::write(out.join(format!("gmail-{id}.txt")), text).map_err(|error| error.to_string())?;
        written += 1;
    }
    Ok(written)
}

/// Notion pages the connection can see, as text files under `out`.
pub async fn sync_notion(key: &str, account: &str, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    const VERSION: (&str, &str) = ("Notion-Version", "2022-06-28");
    let search = proxy(key, account, "https://api.notion.com/v1/search", "POST", &[VERSION], Some(json!({"page_size": 25}))).await?;
    let pages = search.pointer("/results").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut written = 0;
    for page in pages.iter().filter(|page| page.get("object").and_then(Value::as_str) == Some("page")) {
        let Some(id) = page.get("id").and_then(Value::as_str) else { continue };
        let title = title_of(page).unwrap_or_else(|| "page".to_string());
        let blocks = proxy(key, account, &format!("https://api.notion.com/v1/blocks/{id}/page_size?page_size=100"),
            "GET", &[VERSION], None).await?;
        let mut lines = vec![format!("# {title}")];
        for block in blocks.pointer("/results").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(kind) = block.get("type").and_then(Value::as_str) else { continue };
            let text = block.get(kind).map(rich_text).unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }
            lines.push(match kind {
                "heading_1" => format!("# {text}"),
                "heading_2" => format!("## {text}"),
                "heading_3" => format!("### {text}"),
                "bulleted_list_item" | "to_do" => format!("- {text}"),
                "numbered_list_item" => format!("1. {text}"),
                "quote" | "callout" => format!("> {text}"),
                _ => text,
            });
        }
        std::fs::write(out.join(format!("notion-{id}.md")), lines.join("\n")).map_err(|error| error.to_string())?;
        written += 1;
    }
    Ok(written)
}

/// The first text/plain part of a MIME tree, decoded.
fn find_body(part: &Value) -> String {
    if part.get("mimeType").and_then(Value::as_str) == Some("text/plain") {
        let text = decode_body(part.pointer("/body/data").and_then(Value::as_str).unwrap_or_default());
        if !text.trim().is_empty() {
            return text;
        }
    }
    if let Some(parts) = part.get("parts").and_then(Value::as_array) {
        for child in parts {
            let text = find_body(child);
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    String::new()
}

/// A page's title, from its properties.
fn title_of(page: &Value) -> Option<String> {
    for property in page.pointer("/properties").and_then(Value::as_array)? {
        if property.get("type").and_then(Value::as_str) == Some("title") {
            let title = rich_text(property);
            if !title.trim().is_empty() {
                return Some(title);
            }
        }
    }
    None
}

/// The plain text of a rich-text array.
fn rich_text(value: &Value) -> String {
    value.pointer("/rich_text").and_then(Value::as_array).map(|items| items.iter()
        .filter_map(|item| item.get("plain_text").and_then(Value::as_str)).collect::<Vec<_>>().join("")).unwrap_or_default()
}

/// Base64url, as Gmail's bodies arrive.
fn decode_body(data: &str) -> String {
    use base64::Engine;
    String::from_utf8_lossy(&base64::engine::general_purpose::URL_SAFE.decode(data.as_bytes()).unwrap_or_default()).into_owned()
}

/// HTML without its tags, as a last resort.
fn strip_tags(html: &str) -> String {
    let mut text = String::new();
    let mut tag = false;
    for character in html.chars() {
        match character {
            '<' => tag = true,
            '>' => { tag = false; text.push(' '); }
            _ if !tag => text.push(character),
            _ => {}
        }
    }
    text
}