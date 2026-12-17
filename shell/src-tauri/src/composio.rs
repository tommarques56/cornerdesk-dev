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

/// The provider names the app uses throughout, and the Composio toolkit each one connects through:
/// Google Drive's toolkit is called "googledrive", OneDrive's "one_drive" — asked for under any
/// other name, Composio comes back without a sign-in link.
fn toolkit_for(provider: &str) -> &str {
    match provider {
        "drive" => "googledrive",
        "onedrive" => "one_drive",
        other => other,
    }
}

/// The connections per provider: provider, id, status and the email or name behind them.
pub async fn accounts(route: &Route<'_>) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for provider in ["gmail", "notion", "drive", "onedrive"] {
        let toolkit = toolkit_for(provider);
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
                "toolkit": provider,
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
pub async fn connect(route: &Route<'_>, provider: &str) -> Result<String, String> {
    let toolkit = toolkit_for(provider);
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

pub async fn disconnect(route: &Route<'_>, provider: &str, account_id: &str) -> Result<(), String> {
    let toolkit = toolkit_for(provider);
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

/// A request through a connection (Composio injects the credentials); the whole answer comes back as
/// it arrived. A file fetched as bytes doesn't come through the proxy at all: the answer carries a
/// signed download link in `/binary_data/url`, which the app fetches itself.
async fn proxy_raw(route: &Route<'_>, toolkit: &str, endpoint: &str, method: &str, headers: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
    let parameters: Vec<Value> = headers.iter().map(|(name, value)| json!({"name": name, "value": value, "type": "header"})).collect();
    match route {
        Route::Direct(key) => call_mcp(key, "COMPOSIO_PROXY_EXECUTE", json!({
            "toolkit_slug": toolkit,
            "endpoint": endpoint,
            "method": method,
            "body": body,
            "parameters": parameters,
        })).await,
        Route::Proxy { url, token } => call_proxy(url, token, json!({
            "action": "proxy",
            "toolkit": toolkit,
            "endpoint": endpoint,
            "method": method,
            "body": body,
            "parameters": parameters,
        })).await,
    }
}

/// A request through a connection (Composio injects the credentials); the upstream answer comes back
/// as JSON.
async fn proxy(route: &Route<'_>, toolkit: &str, endpoint: &str, method: &str, headers: &[(&str, &str)], body: Option<Value>) -> Result<Value, String> {
    let data = proxy_raw(route, toolkit, endpoint, method, headers, body).await?;
    let upstream = data.get("data").cloned().unwrap_or(data);
    Ok(match upstream {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        other => other,
    })
}

/// How many messages one sandbox batch may take. The cell fetches them one at a time (proxy_execute
/// deadlocks under threads), stops accepting new ones after twelve seconds and stops downloading
/// attachments after twenty, then packs what it has and hands back a download link — inside the
/// proxy's forty-five second patience. Messages left over simply come in the next batch.
const BATCH: usize = 40;

/// Gmail's messages — the whole mailbox, however old — as text files under `out`. `since` is a
/// "YYYY-MM-DD" date: only messages received after it are listed (a periodic check passes the date of
/// the last one; the first read walks the whole mailbox to the oldest message). The list is paged to
/// the end (Gmail reports up to 500 ids per page); messages already on disk are left alone. Before
/// listing, Gmail's own count of the mailbox is read (`/profile` → `messagesTotal`) and compared
/// with what was listed, so "we have them all" is checked against the source of truth rather than
/// assumed.
///
/// The reading itself runs in batches inside Composio's own sandbox (see read_batch): one call sends
/// a whole batch of ids, the sandbox fetches the messages straight from Gmail (eight at a time, with
/// their attachments), packs the result and hands back a download link. That is eighty messages per
/// round trip through the proxy instead of one, and no answer ever comes back truncated — the big
/// attachments arrive whole too. If the sandbox route keeps failing, the read falls back to the old
/// way (one message per call, sixteen in flight) so a broken meta tool never empties the mailbox.
/// Returns (written, failed): one bad message doesn't stop the sync, the next one retries it.
/// `done` is called as progress is made, so the caller can show a live count; on a full read it also
/// carries the date (epoch ms) of the oldest message seen so far.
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
    eprintln!("cornerdesk-shell: gmail listed {} messages (since {})", ids.len(), since.unwrap_or("the beginning"));
    match mailbox_total {
        Some(expected) if expected > ids.len() => eprintln!(
            "cornerdesk-shell: WARNING — Gmail counts {expected} messages but only {} were listed; the rest are retried on the next sync", ids.len()),
        Some(expected) => eprintln!("cornerdesk-shell: mailbox complete — {expected} of {expected} messages listed"),
        None => {}
    }
    // Only what isn't on disk yet: an earlier read (or an interrupted one) leaves its messages alone.
    let missing: Vec<String> = ids.iter()
        .filter(|id| !out.join(format!("gmail-{id}.txt")).exists())
        .cloned().collect();
    let total = missing.len();
    eprintln!("cornerdesk-shell: gmail has {total} messages left to read");
    let mut written = 0;
    let mut failed = 0;
    let mut step = 0;
    // The oldest message read so far (its internalDate), so the counter can show how far back the
    // reading has gone. Only shown on a full read: an incremental one starts at the newest message.
    let mut oldest: Option<u64> = None;
    // Three batches refused in a row mean the sandbox has gone wrong: a cell that outlived the
    // answer it was given keeps the kernel busy forever, and every later call waits behind it. The
    // kernel is killed through the bash tool (Composio raises a fresh one on the next call) and the
    // read starts over on it; only when that twice fails does the mailbox go the old way.
    let mut refused = 0;
    let mut resets = 0;
    let mut fallback = false;
    for chunk in missing.chunks(BATCH) {
        if fallback {
            break;
        }
        let mut attempt = 0;
        let answer = loop {
            match read_batch(route, out, chunk).await {
                answer @ Ok(_) => break answer,
                Err(error) if attempt < 2 => {
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_secs(3 * attempt as u64)).await;
                    let _ = error;
                }
                Err(error) => break Err(error),
            }
        };
        match answer {
            Ok((batch_written, internal)) => {
                written += batch_written;
                // A few messages report an internalDate of zero (or none at all); those never
                // stand for the oldest message read, so they're left out of the comparison.
                if let Some(when) = internal.filter(|when| *when > 946_944_000_000) {   // after 2000
                    if oldest.map_or(true, |oldest| when < oldest) {
                        oldest = Some(when);
                    }
                }
                refused = 0;
            }
            Err(error) => {
                failed += chunk.len();
                refused += 1;
                eprintln!("cornerdesk-shell: a batch of {} Gmail messages couldn't be read: {error}", chunk.len());
                if refused >= 3 {
                    if resets < 2 {
                        resets += 1;
                        refused = 0;
                        eprintln!("cornerdesk-shell: the sandbox looks stuck; killing its kernel so a fresh one takes over");
                        reset_sandbox(route).await;
                        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    } else {
                        fallback = true;
                    }
                }
            }
        }
        step += chunk.len();
        eprintln!("cornerdesk-shell: gmail reading, {step} of {total}");
        done(step, total, if since.is_none() { oldest } else { None });
    }
    if fallback {
        eprintln!("cornerdesk-shell: the sandbox route keeps failing; reading the rest one message at a time");
        let offset = step;
        let (old_written, old_failed) = sync_gmail_legacy(route, out, &missing, &mut |s, t, o| done(offset + s, t, o)).await?;
        written += old_written;
        failed += old_failed;
    } else {
        done(step, total, if since.is_none() { oldest } else { None });
    }
    if failed > 0 {
        eprintln!("cornerdesk-shell: gmail sync finished with {failed} unreadable messages (retried next time)");
    }
    Ok((written, failed))
}

/// The sandbox kernel runs one cell at a time; a cell that outlived the answer it was given keeps
/// every later call waiting behind it forever. The bash tool is a way in beside the kernel: it
/// kills the kernel process, and Composio raises a fresh one on the next workbench call.
async fn reset_sandbox(route: &Route<'_>) {
    let command = "pid=$(ps aux | grep ipykernel_launcher | grep -v grep | awk '{print $2}' | head -1); if [ -n \"$pid\" ]; then sudo -n kill -9 \"$pid\" && echo killed; else echo no-kernel; fi";
    match call_tool(route, "COMPOSIO_REMOTE_BASH_TOOL", json!({"command": command})).await {
        Ok(data) => eprintln!("cornerdesk-shell: sandbox reset: {}",
            data.pointer("/stdout").and_then(Value::as_str).unwrap_or_default().trim()),
        Err(error) => eprintln!("cornerdesk-shell: the sandbox reset couldn't be done: {error}"),
    }
}

/// The old way, kept as the fallback: one call per message, sixteen in flight, each retried twice.
/// Slower than the sandbox batches but it needs nothing beyond the plain proxy.
async fn sync_gmail_legacy(route: &Route<'_>, out: &Path, ids: &[String], mut done: impl FnMut(usize, usize, Option<u64>)) -> Result<(usize, usize), String> {
    let total = ids.len();
    let mut written = 0;
    let mut failed = 0;
    let mut step = 0;
    let mut oldest: Option<u64> = None;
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
                if let Some(when) = internal.filter(|when| *when > 946_944_000_000) {
                    if oldest.map_or(true, |oldest| when < oldest) {
                        oldest = Some(when);
                    }
                }
            }
            Ok((false, _)) => {}
            Err(error) => {
                failed += 1;
                eprintln!("cornerdesk-shell: a Gmail message couldn't be read: {error}");
            }
        }
        if step % 25 == 0 {
            done(step, total, oldest);
        }
    }
    done(step, total, oldest);
    Ok((written, failed))
}

/// One batch of messages read inside Composio's sandbox: the sandbox fetches each message straight
/// from Gmail (eight at a time), takes the text and the attachments, packs everything into one
/// bundle on its file mount and answers with a signed download link for it (no uploading — the
/// mount hands the file over directly, in about a second). The link is fetched here and unpacked
/// under `out`. Returns (written, oldest internalDate of the batch).
async fn read_batch(route: &Route<'_>, out: &Path, ids: &[String]) -> Result<(usize, Option<u64>), String> {
    let script = batch_script(ids);
    let data = call_tool(route, "COMPOSIO_REMOTE_WORKBENCH", json!({"code_to_execute": script})).await?;
    let stdout = data.pointer("/stdout").and_then(Value::as_str).unwrap_or_default().to_string();
    let line = stdout.lines().rev()
        .find(|line| line.starts_with("BATCH_RESULT "))
        .ok_or_else(|| "the sandbox didn't finish the batch".to_string())?;
    let report: Value = serde_json::from_str(line.trim_start_matches("BATCH_RESULT "))
        .map_err(|error| format!("the batch report isn't readable: {error}"))?;
    let url = report.pointer("/s3_url").and_then(Value::as_str)
        .ok_or_else(|| "the sandbox didn't hand back a download link".to_string())?;
    let bundle = reqwest::Client::new()
        .get(url)
        .send().await.map_err(|error| format!("the batch download can't be reached: {error}"))?
        .error_for_status().map_err(|error| format!("the batch download failed: {error}"))?
        .text().await.map_err(|error| format!("the batch download can't be read: {error}"))?;
    let (written, oldest) = unpack_batch(&bundle, out)?;
    Ok((written, oldest))
}

/// The script one batch runs in the sandbox. It fetches the messages one at a time (proxy_execute
/// deadlocks under threads), gives itself up after twelve seconds of starting new ones, and keeps
/// everything it read in memory — the file mount costs about a second per file operation, so the
/// bundle is written once, in one piece. The text of each message, its attachments and the dates
/// travel as records of `kind|name|length` each followed by a line of base64 (nothing in a mail body
/// can break that).
fn batch_script(ids: &[String]) -> String {
    let ids = serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string());
    r#"import json, io, contextlib, os, time, base64, re
IDS = __IDS__
def parse(r):
    if isinstance(r, str):
        try: return json.loads(r)
        except Exception: return r
    return r
def call(endpoint, params=None):
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        d, _ = proxy_execute("GET", endpoint, "gmail", query_params=params)
    return parse(d)
def b64d(s):
    return base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))
def find_body(p):
    if p.get("mimeType") == "text/plain":
        d = p.get("body", {}).get("data")
        if d:
            t = b64d(d).decode("utf-8", "replace").strip()
            if t: return t
    for c in p.get("parts", []):
        t = find_body(c)
        if t: return t
    return ""
def strip_tags(h):
    return re.sub(r"<[^>]+>", " ", h)
def hdrs(p):
    out = {}
    for h in p.get("headers", []):
        n = h.get("name", "")
        if n not in out: out[n] = h.get("value", "")
    return out
def safe(name):
    s = re.sub(r"[^A-Za-z0-9 ._\-]", "_", name or "").strip(" .")
    return s or "attachment"
meta = {}
texts = {}
atts = {}
counts = {"w": 0, "a": 0}
errors = []
budget = {"bytes": 5000000}
t0 = time.time()
def grab(mid):
    try:
        m = call("https://gmail.googleapis.com/gmail/v1/users/me/messages/" + mid, {"format": "full"})
        p = m.get("payload")
        if not p: return
        if m.get("internalDate"): meta[mid] = m["internalDate"]
        found = []
        def walk(x):
            b = x.get("body", {})
            if x.get("filename") and b.get("attachmentId") and b.get("size", 0) > 0:
                found.append((x["filename"], b["attachmentId"], b["size"]))
            for c in x.get("parts", []): walk(c)
        walk(p)
        # Small attachments travel in the batch; the big ones are left to the attachment pass, which
        # takes them one message at a time. A message whose attachments don't fit the time or the
        # bundle budget keeps its text unwritten on purpose: it stays "left to read" and a later
        # batch takes it whole.
        pending = [(fn, aid, size) for fn, aid, size in found if size <= 1500000]
        if pending and (time.time() - t0 > 25 or budget["bytes"] <= 0): return
        body = find_body(p)
        if not body:
            d = p.get("body", {}).get("data")
            if d: body = strip_tags(b64d(d).decode("utf-8", "replace"))
        got = []
        for fn, aid, size in pending:
            att = call("https://gmail.googleapis.com/gmail/v1/users/me/messages/" + mid + "/attachments/" + aid)
            data = att.get("data") if isinstance(att, dict) else None
            if not data: continue
            got.append((safe(fn), b64d(data)))
            budget["bytes"] -= size
            counts["a"] += 1
        if body.strip():
            h = hdrs(p)
            texts[mid] = "From: " + h.get("From", "") + "\nSubject: " + h.get("Subject", "") + "\nDate: " + h.get("Date", "") + "\n\n" + body
            counts["w"] += 1
        atts[mid] = got
    except Exception as e:
        errors.append(mid + ": " + str(e)[:80])
# One message at a time: proxy_execute deadlocks when several threads call it together, and a
# deadlocked cell outlives every answer the proxy gave it — the sandbox then waits behind it for
# ever. Sequential fetching is slower but it always finishes.
for mid in IDS:
    if time.time() - t0 > 12: break
    grab(mid)
url = None
try:
    parts = []
    for mid, text in texts.items():
        b = base64.b64encode(text.encode("utf-8")).decode()
        parts.append("T|gmail-" + mid + ".txt|" + str(len(b)) + "\n" + b)
    for mid, got in atts.items():
        for fn, raw in got:
            b = base64.b64encode(raw).decode()
            parts.append("A|" + mid + "/" + fn + "|" + str(len(b)) + "\n" + b)
    mb = base64.b64encode(json.dumps(meta).encode()).decode()
    parts.append("M||" + str(len(mb)) + "\n" + mb)
    # One file, one write: the mount charges about a second for every file opened. The link signs
    # the file itself, so it stays where it is — bundles older than the hour the link lives are
    # swept away when the next batch runs.
    os.system("find /mnt/files/cb -maxdepth 1 -name 'b*.txt' -mmin +60 -delete 2>/dev/null || true")
    bundle = "/mnt/files/cb/b" + str(int(time.time())) + ".txt"
    with open(bundle, "w") as f: f.write("\n".join(parts) + "\n")
    try:
        url, err = get_mount_file_url(bundle)
    except Exception:
        url = None
except Exception as e:
    # Whatever went wrong, it is written beside the read and the call still answers, so the app
    # retries the batch instead of waiting on a cell that died in silence.
    try:
        with open("/mnt/files/cb/error.txt", "w") as f: f.write(repr(e))
    except Exception:
        pass
print("BATCH_RESULT " + json.dumps({"s3_url": url, "written": counts["w"], "att": counts["a"], "seconds": round(time.time() - t0, 1), "errors": errors[:5]}))"#
        .replace("__IDS__", &ids)
        .to_string()
}

/// Unpacks a batch bundle: records of `kind|name|length` followed by one line of base64. The text
/// records (T) go into `out`, the attachment records (A) into `out/attachments`, and the dates come
/// out of the meta record (M). Returns (written, oldest internalDate).
fn unpack_batch(bundle: &str, out: &Path) -> Result<(usize, Option<u64>), String> {
    let mut lines = bundle.lines();
    let mut written = 0;
    let mut oldest: Option<u64> = None;
    while let Some(header) = lines.next() {
        let mut parts = header.splitn(3, '|');
        let (Some(kind), Some(name), Some(length)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let length: usize = length.trim().parse().map_err(|error| format!("the batch record header isn't readable: {error}"))?;
        let Some(data) = lines.next() else { break };
        if data.chars().count() != length {
            continue;   // a cut record: the batch is retried from scratch on the next sync
        }
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).unwrap_or_default();
        match kind {
            "T" => {
                let target = out.join(name);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                std::fs::write(&target, &bytes).map_err(|error| error.to_string())?;
                written += 1;
            }
            "A" => {
                if name.contains("..") { continue; }
                let target = out.join("attachments").join(name);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                std::fs::write(&target, &bytes).map_err(|error| error.to_string())?;
            }
            "M" => {
                if let Ok(meta) = serde_json::from_slice::<std::collections::BTreeMap<String, String>>(&bytes) {
                    for when in meta.values().filter_map(|when| when.parse::<u64>().ok()).filter(|when| *when > 946_944_000_000) {
                        if oldest.map_or(true, |oldest| when < oldest) {
                            oldest = Some(when);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok((written, oldest))
}

/// The attachments the messages hold, written under `out/attachments/<message-id>/` so the indexer
/// reads them like any other file. Only the messages that hold attachments are listed (`has:
/// attachment`), and each is asked for in a slim shape (filenames, sizes, attachment ids) that always
/// comes back inline; the files missing on disk then come down one message at a time through a
/// sandbox cell (see fetch_attachments), however big they are. `since` works as in sync_gmail.
/// Returns (written, left behind).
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
    // A stuck sandbox refuses message after message; after six in a row the kernel is killed (as in
    // the text read) and the pass carries on with the fresh one.
    let mut streak = 0;
    let mut resets = 0;
    while let Some(answer) = answers.next().await {
        step += 1;
        match answer {
            Ok((w, big)) => { written += w; too_big += big; streak = 0; }
            Err(error) => {
                eprintln!("cornerdesk-shell: a message's attachments couldn't be read: {error}");
                streak += 1;
                if streak >= 6 && resets < 2 {
                    resets += 1;
                    streak = 0;
                    eprintln!("cornerdesk-shell: the sandbox looks stuck; killing its kernel so a fresh one takes over");
                    reset_sandbox(route).await;
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                }
            }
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

/// One message's attachments. The slim shape asks for only what the attachments need; what's missing
/// on disk then goes down in one sandbox cell that fetches them straight from Gmail — however big
/// they are — stops taking new ones after twenty-five seconds, packs what it has and answers with a
/// signed download link for it. Whatever the cell couldn't reach stays missing and a later pass takes
/// it. Returns (written, left behind).
async fn fetch_attachments(route: &Route<'_>, dir: &Path, id: &str) -> Result<(usize, usize), String> {
    let endpoint = format!("https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}?format=full&fields=payload%28parts%28filename%2CmimeType%2Cbody%28size%2CattachmentId%29%29%29%2CinternalDate");
    let message = proxy(route, "gmail", &endpoint, "GET", &[], None).await?;
    let mut parts: Vec<(String, String, u64)> = Vec::new();
    collect_attachments(&message["payload"], &mut parts);
    if parts.is_empty() {
        return Ok((0, 0));
    }
    let folder = dir.join(id);
    // The files this message still misses, with the name each gets: two attachments called the same
    // thing in one message don't overwrite each other, and a re-run finds them already there.
    let mut missing: Vec<(String, String)> = Vec::new();   // (file name, attachment id)
    let mut used: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (filename, attachment_id, _) in &parts {
        let mut name = safe_name(filename);
        let counter = used.entry(name.clone()).or_insert(1);
        if *counter > 1 {
            let stem = Path::new(&name).file_stem().and_then(|stem| stem.to_str()).unwrap_or("attachment").to_string();
            let extension = Path::new(&name).extension().and_then(|extension| extension.to_str()).map(|extension| format!(".{extension}")).unwrap_or_default();
            name = format!("{stem}-{counter}{extension}");
        }
        *counter += 1;
        if folder.join(&name).exists() {
            continue;
        }
        missing.push((name, attachment_id.clone()));
    }
    if missing.is_empty() {
        return Ok((0, 0));
    }
    let items: Vec<Value> = missing.iter()
        .map(|(name, aid)| json!([name, aid]))
        .collect();
    let script = attachment_script(id, &serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()));
    let data = call_tool(route, "COMPOSIO_REMOTE_WORKBENCH", json!({"code_to_execute": script})).await?;
    let stdout = data.pointer("/stdout").and_then(Value::as_str).unwrap_or_default().to_string();
    let line = stdout.lines().rev()
        .find(|line| line.starts_with("BATCH_RESULT "))
        .ok_or_else(|| "the sandbox didn't finish the attachments".to_string())?;
    let report: Value = serde_json::from_str(line.trim_start_matches("BATCH_RESULT "))
        .map_err(|error| format!("the attachment report isn't readable: {error}"))?;
    let url = report.pointer("/s3_url").and_then(Value::as_str)
        .ok_or_else(|| "the sandbox didn't hand back a download link".to_string())?;
    let bundle = reqwest::Client::new()
        .get(url)
        .send().await.map_err(|error| format!("the download can't be reached: {error}"))?
        .error_for_status().map_err(|error| format!("the download failed: {error}"))?
        .text().await.map_err(|error| format!("the download can't be read: {error}"))?;
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let mut written = 0;
    let mut lines = bundle.lines();
    while let Some(header) = lines.next() {
        let mut fields = header.splitn(3, '|');
        let (Some(kind), Some(name), Some(length)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Ok(length) = length.trim().parse::<usize>() else { continue };
        let Some(data) = lines.next() else { break };
        if kind != "A" || data.chars().count() != length || name.contains("..") {
            continue;
        }
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).unwrap_or_default();
        if bytes.is_empty() {
            continue;
        }
        std::fs::write(folder.join(&name), &bytes).map_err(|error| error.to_string())?;
        written += 1;
    }
    Ok((written, missing.len() - written))
}

/// The script one message's attachments run in the sandbox: fetch each missing one straight from
/// Gmail, stop after twenty-five seconds of fetching, pack what came down and hand back its link.
/// Gmail's message ids and the safe file names are alphanumeric and spaces only, so both drop into
/// the script as-is.
fn attachment_script(id: &str, items: &str) -> String {
    r#"import json, io, contextlib, os, time, base64
MID = "__MID__"
ITEMS = json.loads('__ITEMS__')
def parse(r):
    if isinstance(r, str):
        try: return json.loads(r)
        except Exception: return r
    return r
def call(endpoint):
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        d, _ = proxy_execute("GET", endpoint, "gmail")
    return parse(d)
def b64d(s):
    return base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))
t0 = time.time()
budget = 20000000
done = []
parts = []
for aid, fn in ITEMS:
    # One at a time, and only while there is time and room left: whatever doesn't fit stays missing
    # and a later pass takes it. The bytes stay in memory — the mount charges about a second per
    # file opened, and the bundle is written once, in one piece.
    if time.time() - t0 > 25 or budget <= 0: break
    try:
        att = call("https://gmail.googleapis.com/gmail/v1/users/me/messages/" + MID + "/attachments/" + aid)
    except Exception:
        continue
    data = att.get("data") if isinstance(att, dict) else None
    if not data: continue
    raw = b64d(data)
    budget -= len(raw)
    done.append(fn)
    b = base64.b64encode(raw).decode()
    parts.append("A|" + fn + "|" + str(len(b)) + "\n" + b)
url = None
try:
    # The link signs the file itself: it stays where it is, and bundles older than the hour the
    # link lives are swept away when the next message runs.
    os.system("find /mnt/files/cb -maxdepth 1 -name 'att_*.txt' -mmin +60 -delete 2>/dev/null || true")
    bundle = "/mnt/files/cb/att_" + MID + "_" + str(int(time.time())) + ".txt"
    with open(bundle, "w") as f: f.write("\n".join(parts) + "\n")
    try:
        url, err = get_mount_file_url(bundle)
    except Exception:
        url = None
except Exception:
    url = None
print("BATCH_RESULT " + json.dumps({"s3_url": url, "done": done}))"#
        .replace("__MID__", id)
        .replace("__ITEMS__", items)
        .to_string()
}

/// A call to any Composio tool, both routes: the MCP endpoint directly, or through the proxy (which
/// forwards it with its own key). Used for the remote workbench that reads the mailbox from inside
/// Composio's sandbox.
async fn call_tool(route: &Route<'_>, name: &str, args: Value) -> Result<Value, String> {
    match route {
        Route::Direct(key) => call_mcp(key, name, args).await,
        Route::Proxy { url, token } => call_proxy(url, token, json!({
            "action": "tool", "toolkit": "gmail", "name": name, "arguments": args})).await,
    }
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

/// Everything in Google Drive — every folder, however deep — under `out`, the folders kept as
/// subfolders. The file list covers the whole drive in one listing (Drive's own file endpoint sees
/// every folder at once); the folder names behind it are listed too, so each file lands under the
/// path it sits in. Google Docs, Sheets and Slides come down as text (their own export); every other
/// file comes down as itself: the proxy answers the byte request with a signed download link, which
/// is fetched straight to disk. Files already on disk are left alone. Returns the number written.
pub async fn sync_drive(route: &Route<'_>, out: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    // The folders of the drive: id → (name, parents), so a file's path can be rebuilt from its
    // parents chain.
    let mut folders: std::collections::HashMap<String, (String, Vec<String>)> = std::collections::HashMap::new();
    let mut page: Option<String> = None;
    loop {
        // A hundred a page: a thousand came back as one answer too big for the proxy to carry
        // inline, and Composio then keeps the listing to itself instead of answering.
        let mut endpoint = String::from(
            "https://www.googleapis.com/drive/v3/files?q=mimeType%3D'application%2Fvnd.google-apps.folder'&pageSize=100&fields=nextPageToken,files(id,name,parents)");
        if let Some(token) = &page {
            endpoint.push_str(&format!("&pageToken={token}"));
        }
        let list = proxy(route, "googledrive", &endpoint, "GET", &[], None).await?;
        for folder in list.pointer("/files").and_then(Value::as_array).cloned().unwrap_or_default() {
            if let Some(id) = folder.get("id").and_then(Value::as_str) {
                let name = folder.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                let parents: Vec<String> = folder.get("parents").and_then(Value::as_array)
                    .map(|parents| parents.iter().filter_map(|parent| parent.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                folders.insert(id.to_string(), (name, parents));
            }
        }
        page = list.pointer("/nextPageToken").and_then(Value::as_str).map(str::to_string);
        if page.is_none() {
            break;
        }
    }
    // Every file of the drive, paged to the end.
    let mut files: Vec<Value> = Vec::new();
    page = None;
    loop {
        let mut endpoint = String::from(
            "https://www.googleapis.com/drive/v3/files?pageSize=100&fields=nextPageToken,files(id,name,mimeType,size,parents)");
        if let Some(token) = &page {
            endpoint.push_str(&format!("&pageToken={token}"));
        }
        let list = proxy(route, "googledrive", &endpoint, "GET", &[], None).await?;
        files.extend(list.pointer("/files").and_then(Value::as_array).cloned().unwrap_or_default());
        page = list.pointer("/nextPageToken").and_then(Value::as_str).map(str::to_string);
        if page.is_none() {
            break;
        }
    }
    eprintln!("cornerdesk-shell: drive listed {} files in {} folders", files.len(), folders.len());
    let mut written = 0;
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for file in files {
        let Some(id) = file.get("id").and_then(Value::as_str) else { continue };
        let name = file.get("name").and_then(Value::as_str).unwrap_or(id);
        let mime = file.get("mimeType").and_then(Value::as_str).unwrap_or_default();
        // The path the file sits in: its parents' names, folder by folder up to the root.
        let mut segments: Vec<String> = Vec::new();
        let mut parent = file.get("parents").and_then(Value::as_array)
            .and_then(|parents| parents.first()).and_then(Value::as_str);
        let mut guard = 0;
        while let Some(folder) = parent {
            guard += 1;
            if guard > 30 { break; }
            let Some((folder_name, folder_parents)) = folders.get(folder) else { break };
            if folder_name.is_empty() { break; }
            segments.push(safe_name(folder_name));
            parent = folder_parents.first().map(String::as_str);
        }
        segments.reverse();
        // Google's own formats come down as text; everything else as itself.
        let (export, extension) = match mime {
            "application/vnd.google-apps.document" =>
                (Some(format!("https://www.googleapis.com/drive/v3/files/{id}/export?mimeType=text/plain")), "txt"),
            "application/vnd.google-apps.spreadsheet" =>
                (Some(format!("https://www.googleapis.com/drive/v3/files/{id}/export?mimeType=text/csv")), "csv"),
            "application/vnd.google-apps.presentation" =>
                (Some(format!("https://www.googleapis.com/drive/v3/files/{id}/export?mimeType=text/plain")), "txt"),
            _ => (None, ""),
        };
        let mut file_name = safe_name(name);
        if !extension.is_empty() && !file_name.contains('.') {
            file_name.push_str(&format!(".{extension}"));
        }
        let mut relative = segments.join("/");
        if used.contains(&relative) {
            relative = format!("{relative} ({})", &id.chars().take(8).collect::<String>());
        }
        used.insert(relative.clone());
        let target = out.join(&relative);
        if target.exists() {
            continue;   // down from an earlier pass
        }
        if let Some(export) = export {
            let text = match proxy(route, "googledrive", &export, "GET", &[], None).await? {
                Value::String(text) => text,
                _ => continue,
            };
            if text.trim().is_empty() {
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&target, text).map_err(|error| error.to_string())?;
            written += 1;
            continue;
        }
        // Any other file: the proxy answers the byte request with a signed download link. The proxy
        // carries binary up to 250MB; a file over that (or any other failure of one file) is noted
        // and left, never allowed to stop the rest of the drive.
        let size = file.pointer("/size").and_then(Value::as_u64).unwrap_or(0);
        if size > 250_000_000 {
            eprintln!("cornerdesk-shell: the drive file \"{name}\" ({size} bytes) is over the 250MB the proxy carries; left out");
            continue;
        }
        let answer = match proxy_raw(route, "googledrive",
            &format!("https://www.googleapis.com/drive/v3/files/{id}?alt=media"), "GET", &[], None).await {
            Ok(answer) => answer,
            Err(error) => {
                eprintln!("cornerdesk-shell: the drive file \"{name}\" couldn't be fetched: {error}");
                continue;
            }
        };
        let Some(link) = answer.pointer("/binary_data/url").and_then(Value::as_str) else {
            eprintln!("cornerdesk-shell: the drive file \"{name}\" didn't come back as a download");
            continue;
        };
        if let Err(error) = download_to(link, &target).await {
            eprintln!("cornerdesk-shell: the drive file \"{name}\" couldn't be downloaded: {error}");
            continue;
        }
        written += 1;
    }
    eprintln!("cornerdesk-shell: drive done — {written} files written");
    Ok(written)
}

/// Fetches a link straight to a file on disk, a chunk at a time: drive files run to hundreds of
/// megabytes and must not be held in memory whole.
async fn download_to(link: &str, target: &Path) -> Result<(), String> {
    use futures::StreamExt;
    use std::io::Write;
    let response = reqwest::Client::new()
        .get(link)
        .send().await.map_err(|error| format!("the download can't be reached: {error}"))?
        .error_for_status().map_err(|error| format!("the download failed: {error}"))?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut file = std::fs::File::create(target).map_err(|error| error.to_string())?;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("the download broke off: {error}"))?;
        file.write_all(&chunk).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// OneDrive's "My files", however many folders deep, under `out` — the folders kept as subfolders.
/// Graph lists the drive two hundred items at a time and the folders are walked into; each file comes
/// down through its /content link. A file too big to come back whole, or one whose bytes arrive in a
/// shape that isn't text, is counted and left: the proxy carries text, and the indexer reads the
/// text files like any other. Returns (written, left behind).
pub async fn sync_onedrive(route: &Route<'_>, out: &Path) -> Result<(usize, usize), String> {
    std::fs::create_dir_all(out).map_err(|error| error.to_string())?;
    // (path under the drive, item id, size in bytes)
    let mut files: Vec<(String, String, u64)> = Vec::new();
    // Folders left to walk: (path under the drive, item id — empty id is the drive root). Walking by
    // id keeps the folder names out of the URL, whatever they contain.
    let mut folders: Vec<(String, String)> = vec![(String::new(), String::new())];
    let mut walked = 0;
    while let Some((folder, folder_id)) = folders.pop() {
        walked += 1;
        if walked > 2_000 { break; }
        let mut endpoint = if folder_id.is_empty() {
            String::from("https://graph.microsoft.com/v1.0/me/drive/root/children?$select=id,name,size,folder&$top=200")
        } else {
            format!("https://graph.microsoft.com/v1.0/me/drive/items/{folder_id}/children?$select=id,name,size,folder&$top=200")
        };
        loop {
            let list = proxy(route, "one_drive", &endpoint, "GET", &[], None).await?;
            for item in list.pointer("/value").and_then(Value::as_array).cloned().unwrap_or_default() {
                let Some(id) = item.get("id").and_then(Value::as_str) else { continue };
                let name = safe_name(item.get("name").and_then(Value::as_str).unwrap_or(id));
                let relative = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
                if item.get("folder").is_some() {
                    folders.push((relative, id.to_string()));
                } else {
                    let size = item.pointer("/size").and_then(Value::as_u64).unwrap_or(0);
                    files.push((relative, id.to_string(), size));
                }
            }
            match list.pointer("/@odata.nextLink").and_then(Value::as_str) {
                Some(next) => endpoint = next.to_string(),
                None => break,
            }
        }
    }
    eprintln!("cornerdesk-shell: onedrive listed {} files", files.len());
    let mut written = 0;
    let mut left = 0;
    for (relative, id, size) in &files {
        let target = out.join(relative);
        if target.exists() { continue; }   // down from an earlier pass
        if *size > 20_000_000 {
            left += 1;
            continue;
        }
        let content = proxy(route, "one_drive", &format!("https://graph.microsoft.com/v1.0/me/drive/items/{id}/content"), "GET", &[], None).await?;
        let text = match &content {
            Value::String(text) => text.clone(),
            // Too big to come back inline, or a shape the proxy can't carry: left for a later pass.
            _ => { left += 1; continue; }
        };
        // Binary bytes through a JSON string lose their shape; only text-like files are written.
        if text.chars().take(4_096).any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t')) {
            left += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&target, text.as_bytes()).map_err(|error| error.to_string())?;
        written += 1;
    }
    eprintln!("cornerdesk-shell: onedrive done — {written} written, {left} left behind");
    Ok((written, left))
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