/**
 * The LLM client: speaks the OpenAI chat-completions shape, which is what
 * llama-server, LM Studio and Ollama (/v1) all expose. The phone reaches the
 * PC over the LAN, so the base URL is whatever the server binds on —
 * e.g. http://192.168.1.184:1234/v1 (LM Studio) or :8080/v1 (llama-server).
 */

export interface ChatMessage {
  role: "system" | "user" | "assistant";
  content: string;
}

export interface DisplayMessage {
  id: string;
  role: "user" | "assistant";
  text: string;
  ts: number;
  error?: boolean;
}

export const SYSTEM_PROMPT =
  "You are CornerDesk, a concise, friendly assistant running on the user's local " +
  "machine over their home network. Answer in the language the user writes in. " +
  "Keep replies short unless they ask for detail.";

const TIMEOUT_MS = 120_000;

function joinUrl(base: string, path: string): string {
  return `${base.replace(/\/+$/, "")}${path}`;
}

async function fetchWithTimeout(url: string, init: RequestInit): Promise<Response> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), TIMEOUT_MS);
  try {
    return await fetch(url, { ...init, signal: controller.signal });
  } finally {
    clearTimeout(timer);
  }
}

/** Lists the models the server offers; also used as the connection probe. */
export async function listModels(baseUrl: string): Promise<string[]> {
  const res = await fetchWithTimeout(joinUrl(baseUrl, "/models"), {
    method: "GET",
    headers: { Accept: "application/json" },
  });
  if (!res.ok) throw new Error(`Server answered ${res.status}`);
  const json = (await res.json()) as { data?: { id: string }[] };
  return (json.data ?? []).map((m) => m.id);
}

/** One chat turn. `history` excludes the system prompt. */
export async function chat(
  baseUrl: string,
  model: string,
  history: ChatMessage[]
): Promise<string> {
  const res = await fetchWithTimeout(joinUrl(baseUrl, "/chat/completions"), {
    method: "POST",
    headers: { "Content-Type": "application/json", Accept: "application/json" },
    body: JSON.stringify({
      model: model || undefined,
      messages: [{ role: "system", content: SYSTEM_PROMPT }, ...history],
      stream: false,
      temperature: 0.7,
    }),
  });
  if (!res.ok) {
    const body = await res.text().catch(() => "");
    throw new Error(`Server answered ${res.status}${body ? `: ${body.slice(0, 160)}` : ""}`);
  }
  const json = (await res.json()) as {
    choices?: { message?: { content?: string } }[];
  };
  const text = json.choices?.[0]?.message?.content;
  if (!text) throw new Error("Empty reply from the model");
  return text.trim();
}