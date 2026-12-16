//! Composio (Settings → Connectors): Gmail and Notion brought into the search. Two routes:
//! `Direct` speaks to Composio's MCP endpoint (connect.composio.dev/mcp) with the person's consumer
//! key (`ck_…`); `Proxy` speaks to a small Supabase function that keeps the key server-side and
//! identifies each install by its own user token. Either way, `COMPOSIO_MANAGE_CONNECTIONS` adds,
//! lists and removes connections and `COMPOSIO_PROXY_EXECUTE` calls Gmail's or Notion's API as the
//! connected account (Composio injects the credentials, they never pass through this code). What
//! comes back is written as plain-text files under the connectors folder, which the indexer reads
//! like any other folder.

use futures::stream::StreamExt;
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

/// The MCP endpoint, as a server-sent events stream of JSON-RPC answers. Same minute-long limit as
/// the proxy: a hung call must never stall a sync.
async fn call_mcp(key: &str, tool: &str, args: Value) -> Result<Value, String> {
    tokio::time::timeout(std::time::Duration::from_secs(60), mcp_call(key, tool, args)).await
        .map_err(|_| "Composio took too long to answer".to_string())?
}

async fn mcp_call(key: &str, tool: &str, args: Value) -> Result<Value, String> {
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

/// The proxy function, which hides the key and knows which account belongs to this install. A call that
/// takes longer than a minute is given up on: Composio occasionally hangs on a message, and a sync
/// that waits forever would stall the whole mailbox (the message is retried on the next sync).
async fn call_proxy(url: &str, token: &str, args: Value) -> Result<Value, String> {
    tokio::time::timeout(std::time::Duration::from_secs(60), proxy_call(url, token, args)).await
        .map_err(|_| "the proxy took too long to answer".to_string())?
}

async fn proxy_call(url: &str, token: &str, args: Value) -> Result<Value, String> {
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

/// Gmail's messages — the whole mailbox, however old — as text files under `out`. `since` is a
/// "YYYY-MM-DD" date: only messages received after it are listed (a periodic check passes the date of
/// the last one; the first read walks the whole mailbox to the oldest message). The list is paged to
/// the end (Gmail reports up to 500 ids per page); messages already on disk are left alone, and the
/// messages themselves are fetched a hundred at a time. Before listing, Gmail's own count of the
/// mailbox is read (`/profile` → `messagesTotal`) and compared with what was listed, so "we have them
/// all" is checked against the source of truth rather than assumed. Returns (written, failed): one bad
/// message doesn't stop the sync, the next one retries it. `done` is called as progress is made, so
/// the caller can show a live count; on a full read it also carries the date (epoch ms) of the oldest
/// message seen so far, so the counter can say how far back the reading has gone.
pub async fn sync_gmail(route: &Route<'_>, out: &Path, since: Option<&str>, mut done: impl FnMut(usize, usize, Option<u64>)) -> Result<(usize, usize), String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    // Gmail's authoritative count, used to prove the listing reached the end. Only known on the first
    // full read; an incremental check just trusts the listing.
    let mailbox_total: Option<usize> = proxy(route, "gmail", "https://gmail.googleapis.com/gmail/v1/users/me/profile", "GET", &[], None)
        .await.ok()
        .and_then(|profile| profile.pointer("/messagesTotal").and_then(Value::as_u64))
        .map(|n| n as usize);
    let mut ids: Vec<String> = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut endpoint = String::from("https://gmail.googleapis.com/gmail/v1/users/me/messages?maxResults=500&fields=nextPageToken%2Cmessages%28id%29");
        if let Some(since) = since {
            endpoint.push_str(&format!("&q=after%3A{since}"));
        }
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
    eprintln!("cornerdesk-shell: gmail listed {total} messages (since {})", since.unwrap_or("the beginning"));
    match mailbox_total {
        Some(expected) if expected > total => eprintln!(
            "cornerdesk-shell: WARNING — Gmail counts {expected} messages but only {total} were listed; the rest are retried on the next sync"),
        Some(expected) => eprintln!("cornerdesk-shell: mailbox complete — {expected} of {expected} messages listed"),
        None => {}
    }
    let mut written = 0;
    let mut failed = 0;
    let mut step = 0;
    // The oldest message read so far (its internalDate), so the counter can show how far back the
    // reading has gone. Only shown on a full read: an incremental one starts at the newest message.
    let mut oldest: Option<u64> = None;
    // Sixteen messages in flight at once. Bigger bursts (the hundred this used to run) trip the
    // free proxy's and Composio's concurrency limits, and whole batches come back refused; sixteen
    // keeps the mailbox moving steadily instead. A refused message is retried here — three seconds
    // then six — before it counts as failed, so a rate limit slows the read down instead of emptying it.
    let fetches: Vec<_> = ids.iter().map(|id| {
        let id = id.clone();
        async move {
            let mut attempt = 0;
            loop {
                match fetch_one(route, out, &id).await {
                    answer @ Ok(_) => return answer,
                    Err(error) if attempt < 2 => {
                        attempt += 1;
                        tokio::time::sleep(std::time::Duration::from_secs(3 * attempt as u64)).await;
                        let _ = error;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }).collect();
    let mut answers = futures::stream::iter(fetches).buffer_unordered(16);
    while let Some(answer) = answers.next().await {
        step += 1;
        match answer {
            Ok((true, internal)) => {
                written += 1;
                // A few messages report an internalDate of zero (or none at all); those never
                // stand for the oldest message read, so they're left out of the comparison.
                if let Some(when) = internal.filter(|when| *when > 946_944_000_000) {   // after 2000
                    if oldest.map_or(true, |oldest| when < oldest) {
                        oldest = Some(when);
                    }
                }
            }
            Ok((false, _)) => {}   // already on disk, or nothing to read in it
            Err(error) => {
                failed += 1;
                eprintln!("cornerdesk-shell: a Gmail message couldn't be read: {error}");
            }
        }
        if step % 25 == 0 {
            eprintln!("cornerdesk-shell: gmail reading, {step} of {total}");
            done(step, total, if since.is_none() { oldest } else { None });
        }
    }
    done(step, total, if since.is_none() { oldest } else { None });
    if failed > 0 {
        eprintln!("cornerdesk-shell: gmail sync finished with {failed} unreadable messages (retried next time)");
    }
    Ok((written, failed))
}

/// The attachments the messages hold, written under `out/attachments/<message-id>/` so the indexer
/// reads them like any other file. Only the messages that hold attachments are listed (`has:
/// attachment`), and each is asked for in a slim shape (filenames, sizes, attachment ids) that always
/// comes back inline. What Composio can answer whole comes down as a file; a big attachment is saved
/// to Composio's own sandbox and its answer comes back truncated — those are counted as too big
/// rather than fetched again and again. `since` works as in sync_gmail. Returns (written, too_big).
pub async fn sync_gmail_attachments(route: &Route<'_>, out: &Path, since: Option<&str>, mut done: impl FnMut(usize, usize)) -> Result<(usize, usize), String> {
    let dir = out.join("attachments");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let mut query = String::from("has%3Aattachment");
    if let Some(since) = since {
        query.push_str(&format!("+after%3A{since}"));
    }
    let mut ids: Vec<String> = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut endpoint = String::from("https://gmail.googleapis.com/gmail/v1/users/me/messages?maxResults=500&fields=nextPageToken%2Cmessages%28id%29");
        endpoint.push_str(&format!("&q={query}"));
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
    eprintln!("cornerdesk-shell: gmail listed {total} messages holding attachments");
    let mut written = 0;
    let mut too_big = 0;
    let mut step = 0;
    // Eight at a time: attachment answers are far bigger than message text, and the retry keeps a
    // refused one in line instead of counting it lost.
    let dir_ref = &dir;
    let fetches: Vec<_> = ids.iter().map(|id| {
        let id = id.clone();
        async move {
            let mut attempt = 0;
            loop {
                match fetch_attachments(route, dir_ref, &id).await {
                    answer @ Ok(_) => return answer,
                    Err(error) if attempt < 2 => {
                        attempt += 1;
                        tokio::time::sleep(std::time::Duration::from_secs(3 * attempt as u64)).await;
                        let _ = error;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }).collect();
    let mut answers = futures::stream::iter(fetches).buffer_unordered(8);
    while let Some(answer) = answers.next().await {
        step += 1;
        match answer {
            Ok((w, big)) => { written += w; too_big += big; }
            Err(error) => eprintln!("cornerdesk-shell: a message's attachments couldn't be read: {error}"),
        }
        if step % 10 == 0 {
            eprintln!("cornerdesk-shell: gmail attachments, {step} of {total}");
            done(step, total);
        }
    }
    done(step, total);
    eprintln!("cornerdesk-shell: gmail attachments done — {written} written, {too_big} too big for the proxy");
    Ok((written, too_big))
}

/// One message's attachments. The slim shape asks for only what the attachments need, small enough to
/// always arrive inline (a whole message with its bodies can be far too big for Composio's answer
/// limit). Returns (written, too_big).
async fn fetch_attachments(route: &Route<'_>, dir: &Path, id: &str) -> Result<(usize, usize), String> {
    let endpoint = format!("https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}?format=full&fields=payload%28parts%28filename%2CmimeType%2Cbody%28size%2CattachmentId%29%29%29%2CinternalDate");
    let message = proxy(route, "gmail", &endpoint, "GET", &[], None).await?;
    let mut parts: Vec<(String, String, u64)> = Vec::new();
    collect_attachments(&message["payload"], &mut parts);
    if parts.is_empty() {
        return Ok((0, 0));
    }
    let folder = dir.join(id);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let mut written = 0;
    let mut too_big = 0;
    // The name each file of this message gets, so two attachments called the same thing in one
    // message don't overwrite each other (and a re-run finds them already there).
    let mut used: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (filename, attachment_id, size) in &parts {
        let mut target = folder.join(safe_name(filename));
        let counter = used.entry(target.file_name().unwrap_or_default().to_string_lossy().to_string()).or_insert(1);
        if *counter > 1 {
            let stem = target.file_stem().and_then(|stem| stem.to_str()).unwrap_or("attachment");
            let extension = target.extension().and_then(|extension| extension.to_str()).map(|extension| format!(".{extension}")).unwrap_or_default();
            target = folder.join(format!("{stem}-{counter}{extension}"));
        }
        *counter += 1;
        if target.exists() {
            continue;   // down from an earlier pass
        }
        let base = format!("https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}/attachments/{attachment_id}");
        let attachment = proxy(route, "gmail", &base, "GET", &[], None).await?;
        // The answer comes as the attachment's body itself — {size, data} with the base64url inside
        // (or, for some shapes, the message's own body object). Composio keeps a big one to itself
        // (it saves the whole answer to its sandbox and sends a truncated preview): those are fetched
        // piece by piece out of the sandbox instead of being given up on.
        let data = attachment.pointer("/data").and_then(Value::as_str)
            .or_else(|| attachment.pointer("/body/data").and_then(Value::as_str));
        let bytes = if let Some(data) = data {
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE.decode(data.as_bytes()).unwrap_or_default()
        } else if let Some(file) = attachment.pointer("/remote_file_info/file_path").and_then(Value::as_str) {
            match sandbox_attachment(route, file, *size).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    too_big += 1;
                    eprintln!("cornerdesk-shell: the {size}-byte attachment \"{filename}\" of {id} couldn't be fetched piece by piece: {error}");
                    continue;
                }
            }
        } else {
            too_big += 1;
            eprintln!("cornerdesk-shell: the {size}-byte attachment \"{filename}\" of {id} is too big to come through the proxy");
            continue;
        };
        if bytes.is_empty() {
            too_big += 1;
            continue;
        }
        std::fs::write(&target, &bytes).map_err(|error| error.to_string())?;
        written += 1;
    }
    Ok((written, too_big))
}

/// A call to any Composio tool, both routes: the MCP endpoint directly, or through the proxy (which
/// forwards it with its own key). Used for the remote bash tool that reads the sandbox where a big
/// answer was kept.
async fn call_tool(route: &Route<'_>, name: &str, args: Value) -> Result<Value, String> {
    match route {
        Route::Direct(key) => call_mcp(key, name, args).await,
        Route::Proxy { url, token } => call_proxy(url, token, json!({
            "action": "tool", "toolkit": "gmail", "name": name, "arguments": args})).await,
    }
}

/// One run of a Python line in Composio's sandbox, retried like any call. The bash tool answers with
/// its stdout; anything else (a failed command, an unreachable sandbox) is an error.
async fn sandbox_python(route: &Route<'_>, file: &str, tail: &str) -> Result<String, String> {
    let program = format!(
        "import json; d=json.load(open('{file}')); b=d['results'][0]['response']['data']['data']['data']; {tail}");
    let command = format!("python3 -c \"{program}\"");
    let mut attempt = 0;
    loop {
        match call_tool(route, "COMPOSIO_REMOTE_BASH_TOOL", json!({"command": command})).await {
            Ok(data) => return Ok(data.pointer("/stdout").and_then(Value::as_str).unwrap_or_default().to_string()),
            Err(error) if attempt < 2 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_secs(3 * attempt as u64)).await;
                let _ = error;
            }
            Err(error) => return Err(error),
        }
    }
}

/// The bytes of an attachment Composio kept in its sandbox, fetched in pieces: the whole answer is
/// far too big to come through any one call, but the sandbox's bash tool reads the file the answer
/// was saved to, and a slice of its base64 fits in one answer. The sandbox's stdout holds about
/// 40k characters; 24,000 keeps every slice well clear of that mark (a short slice would mean a
/// cut, and is refused — bigger slices did get cut once, smaller ones don't).
async fn sandbox_attachment(route: &Route<'_>, file: &str, size: u64) -> Result<Vec<u8>, String> {
    // Gmail never carries an attachment beyond its message limit; anything claiming more than that
    // isn't worth a thousand calls.
    if size > 25_000_000 {
        return Err("bigger than Gmail itself".to_string());
    }
    let total: usize = sandbox_python(route, file, "print(len(b))").await?
        .trim().parse().map_err(|error| format!("the sandbox answer isn't readable: {error}"))?;
    const CHUNK: usize = 24_000;
    let mut text = String::new();
    let mut start = 0;
    while start < total {
        let end = (start + CHUNK).min(total);
        let piece = sandbox_python(route, file, &format!("print(b[{start}:{end}])")).await?.trim_end().to_string();
        if piece.len() != end - start {
            return Err(format!("the sandbox cut the slice at {start}"));
        }
        text.push_str(&piece);
        start = end;
    }
    use base64::Engine;
    Ok(base64::engine::general_purpose::URL_SAFE.decode(text.as_bytes()).unwrap_or_default())
}

/// The attachment parts of a MIME tree: parts that carry a filename and an attachment id (inline
/// images in the body have no filename and are left out).
fn collect_attachments(part: &Value, found: &mut Vec<(String, String, u64)>) {
    let filename = part.pointer("/filename").and_then(Value::as_str).unwrap_or_default();
    let attachment_id = part.pointer("/body/attachmentId").and_then(Value::as_str).unwrap_or_default();
    let size = part.pointer("/body/size").and_then(Value::as_u64).unwrap_or(0);
    if !filename.is_empty() && !attachment_id.is_empty() && size > 0 {
        found.push((filename.to_string(), attachment_id.to_string(), size));
    }
    if let Some(children) = part.get("parts").and_then(Value::as_array) {
        for child in children {
            collect_attachments(child, found);
        }
    }
}

/// A file name that stays inside its folder: nothing that could climb out, nothing empty.
fn safe_name(name: &str) -> String {
    let mut safe: String = name.chars()
        .map(|character| if character.is_alphanumeric() || character == ' ' || character == '-' || character == '_' || character == '.' { character } else { '_' })
        .collect();
    if safe.is_empty() || safe.trim_matches('.') .is_empty() {
        safe = "attachment".to_string();
    }
    safe
}

/// One message, written as a text file. Ok((false, _)) when there's nothing to write: it's already on
/// disk from an earlier sync, or the message holds no text (an image, an empty draft). The date that
/// comes back with it (epoch ms, Gmail's `internalDate`) lets the sync report how far back it has read.
async fn fetch_one(route: &Route<'_>, out: &Path, id: &str) -> Result<(bool, Option<u64>), String> {
    let file = out.join(format!("gmail-{id}.txt"));
    if file.exists() {
        return Ok((false, None));
    }
    let base = format!("https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}");
    let message = proxy(route, "gmail", &format!("{base}?format=full"), "GET", &[], None).await?;
    let internal = message.pointer("/internalDate").and_then(Value::as_str)
        .and_then(|text| text.parse::<u64>().ok());
    // A big answer doesn't come back inline: Composio saves it to its sandbox and returns a truncated
    // preview (the wrapper carries remote_file_info instead of the message). The full text of those
    // isn't reachable, so the message comes back with its headers and snippet instead — it stays in
    // the index, searchable by who, when and what.
    if message.get("payload").is_none() && (message.get("remote_file_info").is_some() || message.get("results").is_some()) {
        let small = proxy(route, "gmail",
            &format!("{base}?format=metadata&metadataHeaders=From&metadataHeaders=Subject&metadataHeaders=Date&metadataHeaders=To"),
            "GET", &[], None).await?;
        let payload = &small["payload"];
        let snippet = small.get("snippet").and_then(Value::as_str).unwrap_or_default();
        let text = format!("{}\n\n{}", message_headers(payload, &["From", "Subject", "Date", "To"]), snippet);
        std::fs::write(&file, text).map_err(|error| error.to_string())?;
        return Ok((true, internal));
    }
    let payload = &message["payload"];
    let body = find_body(payload);
    let body = if body.trim().is_empty() {
        strip_tags(&decode_body(payload.pointer("/body/data").and_then(Value::as_str).unwrap_or_default()))
    } else {
        body
    };
    if body.trim().is_empty() {
        return Ok((false, internal));
    }
    let text = format!("{}\n\n{}", message_headers(payload, &["From", "Subject", "Date"]), body);
    std::fs::write(&file, text).map_err(|error| error.to_string())?;
    Ok((true, internal))
}

/// The asked-for headers of a message's payload, as "Name: value" lines.
fn message_headers(payload: &Value, names: &[&str]) -> String {
    let found = |name: &str| -> String {
        payload.pointer("/headers").and_then(Value::as_array).and_then(|headers| headers.iter()
            .find(|header| header.get("name").and_then(Value::as_str)
                .is_some_and(|shown| shown.eq_ignore_ascii_case(name)))
            .and_then(|header| header.get("value").and_then(Value::as_str))
            .map(str::to_string)).unwrap_or_default()
    };
    names.iter().map(|name| format!("{name}: {}", found(name))).collect::<Vec<_>>().join("\n")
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