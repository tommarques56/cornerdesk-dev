// CornerDesk's composio-proxy: the consumer key stays here; CornerDesk installs talk to this
// function with a per-install user token instead. The function forwards to Composio's MCP
// endpoint (connect.composio.dev/mcp) and keeps, in the connections table, which account
// belongs to which user token, so every user signs in with their own account.
import { createClient } from "https://esm.sh/@supabase/supabase-js@2";

const MCP = "https://connect.composio.dev/mcp";
const KEY = Deno.env.get("COMPOSIO_KEY") ?? "";

const db = createClient(
  Deno.env.get("SUPABASE_URL") ?? "http://127.0.0.1:54321",
  Deno.env.get("SUPABASE_SERVICE_ROLE_KEY") ?? "",
);

/// One MCP tools/call; the tool's JSON answer comes back as its "data". Composio occasionally hangs
/// on a message; the call is given up on after 45 seconds so one bad message never stalls a sync.
async function mcp(tool: string, args: unknown): Promise<Record<string, unknown>> {
  const response = await fetch(MCP, {
    method: "POST",
    headers: {
      "x-consumer-api-key": KEY,
      "Content-Type": "application/json",
      Accept: "application/json, text/event-stream",
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: tool, arguments: args } }),
    signal: AbortSignal.timeout(45_000),
  });
  const text = await response.text();
  const line = text.split("\n").reverse().find((candidate) => candidate.startsWith("data: "));
  if (!line) throw new Error(`Composio didn't answer: ${text.slice(0, 200)}`);
  const rpc = JSON.parse(line.slice(6));
  if (rpc.error) throw new Error(rpc.error.message);
  const inner = JSON.parse(rpc.result?.content?.[0]?.text ?? "{}");
  if (inner.successful === false) throw new Error(inner.error ?? "Composio refused the call");
  return (inner.data ?? inner) as Record<string, unknown>;
}

Deno.serve(async (request) => {
  const cors = {
    "Access-Control-Allow-Origin": "*",
    "Access-Control-Allow-Headers": "content-type, authorization, x-user-token",
    "Access-Control-Allow-Methods": "POST, OPTIONS",
  };
  if (request.method === "OPTIONS") return json({ ok: true }, cors);
  const user = request.headers.get("x-user-token");
  if (!user) return json({ ok: false, error: "missing x-user-token" }, cors);
  let body: Record<string, unknown>;
  try {
    body = await request.json();
  } catch {
    return json({ ok: false, error: "the body isn't JSON" }, cors);
  }
  const toolkit = String(body.toolkit ?? "").toLowerCase();
  try {
    switch (body.action) {
      case "connect": {
        const data = await mcp("COMPOSIO_MANAGE_CONNECTIONS", { toolkits: [{ name: toolkit, action: "add" }] });
        const result = (data.results as Record<string, Record<string, unknown>>)?.[toolkit] ?? {};
        const accounts = (result.accounts ?? []) as Array<Record<string, unknown>>;
        await db.from("connections").upsert({
          user_token: user,
          toolkit,
          account_id: String(accounts[0]?.id ?? ""),
          status: "initiated",
          email: "",
        }, { onConflict: "user_token,toolkit" });
        return json({ ok: true, data: { redirect_url: result.redirect_url } }, cors);
      }
      case "list": {
        const data = await mcp("COMPOSIO_MANAGE_CONNECTIONS", { toolkits: [{ name: toolkit, action: "list" }] });
        const result = (data.results as Record<string, Record<string, unknown>>)?.[toolkit] ?? {};
        return json({ ok: true, data: { status: result.status, accounts: result.accounts ?? [] } }, cors);
      }
      case "disconnect": {
        const { data: row } = await db.from("connections").select("account_id").eq("user_token", user)
          .eq("toolkit", toolkit).maybeSingle();
        // The app knows the account from the list; the table only holds connections started through
        // this proxy, so a connection made elsewhere (or before) falls back to what Composio reports.
        let accountId = String(body.accountId ?? "");
        if (!accountId && row?.account_id) accountId = String(row.account_id);
        if (!accountId) {
          const data = await mcp("COMPOSIO_MANAGE_CONNECTIONS", { toolkits: [{ name: toolkit, action: "list" }] });
          const result = (data.results as Record<string, Record<string, unknown>>)?.[toolkit] ?? {};
          const accounts = (result.accounts ?? []) as Array<Record<string, unknown>>;
          accountId = String(accounts[0]?.id ?? "");
        }
        if (accountId) {
          await mcp("COMPOSIO_MANAGE_CONNECTIONS", {
            toolkits: [{ name: toolkit, action: "remove", account_id: accountId }],
          });
        }
        await db.from("connections").delete().eq("user_token", user).eq("toolkit", toolkit);
        return json({ ok: true, data: {} }, cors);
      }
      case "proxy": {
        const data = await mcp("COMPOSIO_PROXY_EXECUTE", {
          toolkit_slug: toolkit,
          endpoint: body.endpoint,
          method: body.method,
          body: body.body ?? null,
          parameters: body.parameters ?? [],
        });
        return json({ ok: true, data }, cors);
      }
      case "tool": {
        // Any other Composio tool (the remote bash/workbench tools that read the sandbox where a
        // big answer was kept). The app names the tool and its arguments.
        const data = await mcp(String(body.name ?? ""), (body.arguments as Record<string, unknown>) ?? {});
        return json({ ok: true, data }, cors);
      }
      default:
        return json({ ok: false, error: `unknown action ${body.action}` }, cors);
    }
  } catch (error) {
    return json({ ok: false, error: error instanceof Error ? error.message : String(error) }, cors);
  }
});

function json(value: unknown, headers: Record<string, string>) {
  return new Response(JSON.stringify(value), { headers: { ...headers, "Content-Type": "application/json" } });
}