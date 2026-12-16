//! Composio (Settings → Connectors): Gmail and Notion brought into the search. The API key (a consumer key,
//! `ck_…`) stays in settings.json on this computer and speaks to Composio's MCP endpoint at
//! `connect.composio.dev/mcp` with the `x-consumer-api-key` header: `COMPOSIO_MANAGE_CONNECTIONS` adds, lists and
//! removes connections, `COMPOSIO_PROXY_EXECUTE` calls Gmail's or Notion's API as the connected account (Composio
//! injects the credentials, they never pass through this code). What comes back is written as plain-text files
//! under the connectors folder, which the indexer reads like any other folder.

use serde_json::{json, Value};
use std::path::Path;

const MCP: &str = "https://connect.composio.dev/mcp";

/// One MCP tools/call; the tool's JSON answer comes back as its "data".
async fn call(key: &str, tool: &str, args: Value) -> Result<Value, String> {
    let response = reqwest::Client::new()
        .post(MCP)
        .header("x-consumer-api-key", key)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}}))
        .send().await.map_err(|error| format!("Composio can't be reached: {error}"))?;
    let text = response.text().await.unwrap_or_default();
    // The answer arrives as a server-sent events stream; a "data:" line carries the JSON-RPC answer.
    let line = text.lines().rev().find(|line| line.starts_with("data: "))
        .ok_or_else(|| format!("Composio didn't answer: {}", first(&text)))?;
    let rpc: Value = serde_json::from_str(line.trim_start_matches("data: "))
        .map_err(|error| format!("Composio's answer isn't readable: {error}"))?;
    if let Some(message) = rpc.pointer("/error/message").and_then(Value::as_str) {
        return Err(message.to_string());
    }
    let result = rpc.get("result").ok_or_else(|| format!("Composio didn't answer: {}", first(&text)))?;
    let inner: Value = result.pointer("/content/0/text").and_then(Value::as_str)
        .and_then(|text| serde_json::from_str(text).ok()).unwrap_or(Value::Null);
    if inner.get("successful").and_then(Value::as_bool) == Some(false) {
        return Err(inner.pointer("/error").and_then(Value::as_str).unwrap_or(&text).to_string());
    }
    Ok(inner.get("data").cloned().unwrap_or(inner))
}

/// The start of an answer, for errors.
fn first(text: &str) -> String {
    text.chars().take(200).collect()
}

/// The connections per toolkit: toolkit, id, status and the email or name behind them.
pub async fn accounts(key: &str) -> Result<Vec<Value>, String> {
    let data = call(key, "COMPOSIO_MANAGE_CONNECTIONS", json!({"toolkits": [
        {"name": "gmail", "action": "list"},
        {"name": "notion", "action": "list"},
    ]})).await?;
    let mut out = Vec::new();
    for toolkit in ["gmail", "notion"] {
        let Some(results) = data.pointer(&format!("/results/{toolkit}")) else { continue };
        for account in results.pointer("/accounts").and_then(Value::as_array).cloned().unwrap_or_default() {
            out.push(json!({
                "toolkit": toolkit,
                "id": account.get("id").and_then(Value::as_str).unwrap_or(""),
                "status": account.get("status").and_then(Value::as_str).unwrap_or(""),
                "who": account.pointer("/user_info/email").and_then(Value::as_str)
                    .or_else(|| account.pointer("/user_info/name").and_then(Value::as_str))
                    .unwrap_or(""),
            }));
        }
    }
    Ok(out)
}

/// Starts a connection and returns the URL the person signs in at (it expires after ten minutes).
pub async fn connect(key: &str, toolkit: &str) -> Result<String, String> {
    let data = call(key, "COMPOSIO_MANAGE_CONNECTIONS", json!({"toolkits": [
        {"name": toolkit, "action": "add"},
    ]})).await?;
    data.pointer(&format!("/results/{toolkit}/redirect_url")).and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "Composio didn't return a sign-in link".to_string())
}

pub async fn disconnect(key: &str, toolkit: &str, account_id: &str) -> Result<(), String> {
    call(key, "COMPOSIO_MANAGE_CONNECTIONS", json!({"toolkits": [
        {"name": toolkit, "action": "remove", "account_id": account_id},
    ]})).await?;
    Ok(())
}

/// A request through a connection (Composio injects the credentials); the upstream answer comes back as JSON.
async fn proxy(key: &str, toolkit: &str, endpoint: &str, method: &str, headers: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
    let data = call(key, "COMPOSIO_PROXY_EXECUTE", json!({
        "toolkit_slug": toolkit,
        "endpoint": endpoint,
        "method": method,
        "body": body,
        "parameters": headers.iter().map(|(name, value)| json!({"name": name, "value": value, "type": "header"}))
            .collect::<Vec<_>>(),
    })).await?;
    let upstream = data.get("data").cloned().unwrap_or(data);
    Ok(match upstream {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        other => other,
    })
}

/// Gmail's newest messages, as text files under `out`.
pub async fn sync_gmail(key: &str, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    let list = proxy(key, "gmail", "https://gmail.googleapis.com/gmail/v1/users/me/messages?maxResults=25",
        "GET", &[], None).await?;
    let ids = list.pointer("/messages").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut written = 0;
    for id in ids.iter().filter_map(|message| message.get("id").and_then(Value::as_str)) {
        let message = proxy(key, "gmail",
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
pub async fn sync_notion(key: &str, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    const VERSION: (&str, &str) = ("Notion-Version", "2022-06-28");
    let search = proxy(key, "notion", "https://api.notion.com/v1/search", "POST", &[VERSION],
        Some(json!({"page_size": 25}))).await?;
    let pages = search.pointer("/results").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut written = 0;
    for page in pages.iter().filter(|page| page.get("object").and_then(Value::as_str) == Some("page")) {
        let Some(id) = page.get("id").and_then(Value::as_str) else { continue };
        let title = title_of(page).unwrap_or_else(|| "page".to_string());
        let blocks = proxy(key, "notion", &format!("https://api.notion.com/v1/blocks/{id}/page_size?page_size=100"),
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