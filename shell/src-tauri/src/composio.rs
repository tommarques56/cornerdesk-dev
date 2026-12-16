//! Composio (Settings → Connectors): Gmail and Notion brought into the search. Two routes:
//! `Direct` speaks to Composio's MCP endpoint (connect.composio.dev/mcp) with the person's consumer
//! key (`ck_…`); `Proxy` speaks to a small Supabase function that keeps the key server-side and
//! identifies each install by its own user token. Either way, `COMPOSIO_MANAGE_CONNECTIONS` adds,
//! lists and removes connections and `COMPOSIO_PROXY_EXECUTE` calls Gmail's or Notion's API as the
//! connected account (Composio injects the credentials, they never pass through this code). What
//! comes back is written as plain-text files under the connectors folder, which the indexer reads
//! like any other folder.

use serde_json::{json, Value};
use std::path::Path;

const MCP: &str = "https://connect.composio.dev/mcp";

/// How the app reaches Composio.
pub enum Route<'a> {
    /// The MCP endpoint, with the person's key.
    Direct(&'a str),
    /// The local (or remote) proxy, with this install's token.
    Proxy { url: &'a str, token: &'a str },
}

/// The MCP endpoint, as a server-sent events stream of JSON-RPC answers.
async fn call_mcp(key: &str, tool: &str, args: Value) -> Result<Value, String> {
    let response = reqwest::Client::new()
        .post(MCP)
        .header("x-consumer-api-key", key)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}}))
        .send().await.map_err(|error| format!("Composio can't be reached: {error}"))?;
    let text = response.text().await.unwrap_or_default();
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

/// The proxy function, which hides the key and knows which account belongs to this install.
async fn call_proxy(url: &str, token: &str, args: Value) -> Result<Value, String> {
    let response = reqwest::Client::new()
        .post(url)
        .header("x-user-token", token)
        .header("Content-Type", "application/json")
        .json(&args)
        .send().await.map_err(|error| format!("the Composio proxy can't be reached: {error}"))?;
    let value: Value = response.json().await.map_err(|error| format!("the proxy's answer isn't readable: {error}"))?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(value.get("error").and_then(Value::as_str).unwrap_or("the proxy refused the call").to_string());
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

/// The start of an answer, for errors.
fn first(text: &str) -> String {
    text.chars().take(200).collect()
}

/// The connections per toolkit: toolkit, id, status and the email or name behind them.
pub async fn accounts(route: &Route<'_>) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for toolkit in ["gmail", "notion", "drive"] {
        let results = match route {
            Route::Direct(key) => {
                let data = call_mcp(key, "COMPOSIO_MANAGE_CONNECTIONS", json!({"toolkits": [
                    {"name": toolkit, "action": "list"},
                ]})).await?;
                data.pointer(&format!("/results/{toolkit}")).cloned().unwrap_or(Value::Null)
            }
            Route::Proxy { url, token } => call_proxy(url, token, json!({"action": "list", "toolkit": toolkit})).await?,
        };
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
pub async fn connect(route: &Route<'_>, toolkit: &str) -> Result<String, String> {
    let link = match route {
        Route::Direct(key) => {
            let data = call_mcp(key, "COMPOSIO_MANAGE_CONNECTIONS", json!({"toolkits": [
                {"name": toolkit, "action": "add"},
            ]})).await?;
            data.pointer(&format!("/results/{toolkit}/redirect_url")).and_then(Value::as_str).map(str::to_string)
        }
        Route::Proxy { url, token } => {
            let data = call_proxy(url, token, json!({"action": "connect", "toolkit": toolkit})).await?;
            data.get("redirect_url").and_then(Value::as_str).map(str::to_string)
        }
    };
    link.ok_or_else(|| "Composio didn't return a sign-in link".to_string())
}

pub async fn disconnect(route: &Route<'_>, toolkit: &str, account_id: &str) -> Result<(), String> {
    match route {
        Route::Direct(key) => {
            call_mcp(key, "COMPOSIO_MANAGE_CONNECTIONS", json!({"toolkits": [
                {"name": toolkit, "action": "remove", "account_id": account_id},
            ]})).await?;
            Ok(())
        }
        Route::Proxy { url, token } => {
            call_proxy(url, token, json!({"action": "disconnect", "toolkit": toolkit, "account_id": account_id})).await?;
            Ok(())
        }
    }
}

/// A request through a connection (Composio injects the credentials); the upstream answer comes back as JSON.
async fn proxy(route: &Route<'_>, toolkit: &str, endpoint: &str, method: &str, headers: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
    let parameters: Vec<Value> = headers.iter().map(|(name, value)| json!({"name": name, "value": value, "type": "header"})).collect();
    let data = match route {
        Route::Direct(key) => call_mcp(key, "COMPOSIO_PROXY_EXECUTE", json!({
            "toolkit_slug": toolkit,
            "endpoint": endpoint,
            "method": method,
            "body": body,
            "parameters": parameters,
        })).await?,
        Route::Proxy { url, token } => call_proxy(url, token, json!({
            "action": "proxy",
            "toolkit": toolkit,
            "endpoint": endpoint,
            "method": method,
            "body": body,
            "parameters": parameters,
        })).await?,
    };
    let upstream = data.get("data").cloned().unwrap_or(data);
    Ok(match upstream {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        other => other,
    })
}

/// Gmail's messages — the whole mailbox, however old — as text files under `out`. The list is paged
/// to the end (Gmail reports up to 500 ids per page); messages already on disk from an earlier sync
/// are left alone, so a periodic sync only reads what arrived since. `done` is called as each message
/// lands, so the caller can show progress.
pub async fn sync_gmail(route: &Route<'_>, out: &Path, mut done: impl FnMut(usize, usize)) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    let mut ids: Vec<String> = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut endpoint = String::from("https://gmail.googleapis.com/gmail/v1/users/me/messages?maxResults=500");
        if let Some(token) = &page {
            endpoint.push_str(&format!("&pageToken={token}"));
        }
        let list = proxy(route, "gmail", &endpoint, "GET", &[], None).await?;
        for message in list.pointer("/messages").and_then(Value::as_array).cloned().unwrap_or_default() {
            if let Some(id) = message.get("id").and_then(Value::as_str) {
                ids.push(id.to_string());
            }
        }
        page = list.pointer("/nextPageToken").and_then(Value::as_str).map(str::to_string);
        if page.is_none() {
            break;
        }
    }
    let total = ids.len();
    let mut written = 0;
    for (step, id) in ids.iter().enumerate() {
        done(step + 1, total);
        // Already read by an earlier sync: the periodic check only fetches what's new.
        if out.join(format!("gmail-{id}.txt")).exists() {
            continue;
        }
        let message = proxy(route, "gmail",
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

/// Notion pages the connection can see, as text files under `out`. The search is paged to the end.
pub async fn sync_notion(route: &Route<'_>, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    const VERSION: (&str, &str) = ("Notion-Version", "2022-06-28");
    let mut pages: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut body = json!({"page_size": 100});
        if let Some(cursor) = &cursor {
            body["start_cursor"] = json!(cursor);
        }
        let search = proxy(route, "notion", "https://api.notion.com/v1/search", "POST", &[VERSION],
            Some(body)).await?;
        pages.extend(search.pointer("/results").and_then(Value::as_array).cloned().unwrap_or_default());
        let more = search.pointer("/has_more").and_then(Value::as_bool) == Some(true);
        cursor = search.pointer("/next_cursor").and_then(Value::as_str).map(str::to_string);
        if !more || cursor.is_none() {
            break;
        }
    }
    let pages = pages.into_iter().filter(|page| page.get("object").and_then(Value::as_str) == Some("page")).collect::<Vec<_>>();
    let mut written = 0;
    for page in &pages {
        let Some(id) = page.get("id").and_then(Value::as_str) else { continue };
        let title = title_of(page).unwrap_or_else(|| "page".to_string());
        let blocks = proxy(route, "notion", &format!("https://api.notion.com/v1/blocks/{id}/page_size?page_size=100"),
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

/// Drive's Google Docs, Sheets and Slides, as text files under `out`. The file list is paged to the
/// end. Binary files (PDFs, pictures) are left out for now: the proxy carries text, and the indexer
/// reads the text files like any other.
pub async fn sync_drive(route: &Route<'_>, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    let mut files: Vec<Value> = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut endpoint = String::from(
            "https://www.googleapis.com/drive/v3/files?pageSize=1000&fields=nextPageToken,files(id,name,mimeType)");
        if let Some(token) = &page {
            endpoint.push_str(&format!("&pageToken={token}"));
        }
        let list = proxy(route, "drive", &endpoint, "GET", &[], None).await?;
        files.extend(list.pointer("/files").and_then(Value::as_array).cloned().unwrap_or_default());
        page = list.pointer("/nextPageToken").and_then(Value::as_str).map(str::to_string);
        if page.is_none() {
            break;
        }
    }
    let mut written = 0;
    for file in files {
        let Some(id) = file.get("id").and_then(Value::as_str) else { continue };
        let name = file.get("name").and_then(Value::as_str).unwrap_or(id);
        let (export, extension) = match file.get("mimeType").and_then(Value::as_str).unwrap_or_default() {
            "application/vnd.google-apps.document" =>
                (format!("https://www.googleapis.com/drive/v3/files/{id}/export?mimeType=text/plain"), "txt"),
            "application/vnd.google-apps.spreadsheet" =>
                (format!("https://www.googleapis.com/drive/v3/files/{id}/export?mimeType=text/csv"), "csv"),
            "application/vnd.google-apps.presentation" =>
                (format!("https://www.googleapis.com/drive/v3/files/{id}/export?mimeType=text/plain"), "txt"),
            _ => continue,
        };
        let text = match proxy(route, "drive", &export, "GET", &[], None).await? {
            Value::String(text) => text,
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        let mut safe: String = name.chars()
            .map(|character| if character.is_alphanumeric() || character == ' ' || character == '-' { character } else { '_' })
            .collect();
        if safe.is_empty() {
            safe = id.to_string();
        }
        std::fs::write(out.join(format!("{safe}.{extension}")), text).map_err(|error| error.to_string())?;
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