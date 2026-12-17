// The search panel of CornerDesk's Windows and Linux shell (tried out on the Mac first). Every keystroke shows keyword
// results at once (the last word as a prefix); once typing pauses for 120 ms the meaning results replace them (the
// query was embedded while you typed). Results far weaker than the best are folded under "N weaker matches". The
// helper (`cornerdesk search-service`) does the work; the Mac app's panel (Sources/CornerDeskApp/SearchPanel.swift) is the
// reference for how it behaves. results.js has what a result says.
"use strict";

const TYPING_PAUSE = 120;          // ms after the last keystroke until the meaning results show
const ROWS_PER_GROUP = 6;
const FIELD_HEIGHT = 56;
const PANEL_HEIGHT = 480;
const BIG_HEIGHT = 640;   // the panel at its tallest, for the big preview
const WEAKER = "\u0000weaker";     // the selectable row that folds and unfolds the weaker matches
const ASK = "\u0000ask";           // the selectable row that answers the question with the chat model (Qwen3)
// Wayland: the window fills the screen and this page places the panel (the shell's wayland.rs).
const fillsScreen = new URLSearchParams(location.search).has("fills");
// A group's name in the window's kind filters.
const FILTER_OF = { Screenshots: "screenshots", Images: "images", Documents: "documents", Video: "video",
                    Audio: "audio" };

const $ = (id) => document.getElementById(id);
const $panel = $("panel"), $query = $("query"), $body = $("body"), $list = $("list"), $preview = $("preview");
const $footer = $("footer"), $summary = $("summary"), $keys = $("keys"), $activity = $("activity");
const $modeSwitch = $("mode-switch"), $modeSearch = $("mode-search"), $modeAsk = $("mode-ask");

const state = {
  generation: 0,
  finalGeneration: -1,   // the generation whose meaning results are showing: late keyword results don't replace them
  timer: null,
  composing: false,
  input: "",              // last submitted field value: the input after compositionend is redundant
  phase: "empty",        // empty | words | meaning | wordsOnly | codeHint
  hasCode: true,         // code search has folders (the state's hasCode)
  text: "",              // what was searched (without "code:")
  isCode: false,
  strong: [],
  weaker: [],
  groups: [],
  showWeaker: false,
  selection: null,       // a result's path, or WEAKER
  navigated: false,      // the arrow keys moved the selection since the last edit
  encoder: "stopped",
  height: FIELD_HEIGHT,
  error: null,
  indexing: null,        // {done, total} while the index helper works through new files
  caveat: null,          // why results may be incomplete right now (the shell's status.rs)
  ask: null,             // the question being answered: {tag, phase, text, sources, done, …} (null: none)
  chatModel: { installed: false },   // the chat model (Qwen3), from chat_model_state
  askMode: false,        // the field's button switched to ask: ↩ answers the question instead of opening a result
};
let askCount = 0;
let debugPending = false;

// MARK: Searching

function queryChanged(event) {
  if (state.composing || event?.isComposing) return;
  if (event?.type === "input" && $query.value === state.input) return;
  state.input = $query.value;
  closeBig();
  // A new question ends the answer in flight (the helper stops it at its next token).
  if (state.ask && !state.ask.done) ask({ op: "ask_stop" }).catch(() => {});
  state.ask = null;
  const generation = ++state.generation;
  clearTimeout(state.timer);
  state.navigated = false;
  state.error = null;
  const typed = $query.value.trim();
  const code = /^code:/i.test(typed);
  const text = code ? typed.slice(5).trim() : typed;
  state.isCode = code;
  if (!typed || (code && !text)) {
    show({ hits: [], strong: 0 }, text, typed ? "codeHint" : "empty");
    return;
  }
  // Words now. The last word is probably half-typed, so it matches as a prefix.
  ask({ op: "search", q: text, code, meaning: false, prefix_last: true, limit: 40 })
    .then((reply) => {
      if (generation === state.generation && state.finalGeneration !== generation) show(reply, text, "words");
    })
    .catch((error) => { if (generation === state.generation) failed(error); });
  // The meaning is embedded now, so its vector is ready when typing pauses: the pause is the whole wait.
  ask({ op: "embed_ahead", q: text, code }).catch(() => {});
  state.timer = setTimeout(() => {
    ask({ op: "search", q: text, code, meaning: true, limit: 40 })
      .then((reply) => {
        if (generation !== state.generation) return;
        state.finalGeneration = generation;
        show(reply, text, reply.meaning ? "meaning" : "wordsOnly");
        if (debugPending) report();
      })
      .catch((error) => { if (generation === state.generation) failed(error); });
  }, TYPING_PAUSE);
}

function show(reply, text, phase) {
  const hits = reply.hits || [];
  const strong = Math.min(reply.strong ?? hits.length, hits.length);
  state.text = text;
  state.phase = phase;
  state.strong = hits.slice(0, strong);
  state.weaker = hits.slice(strong);
  // Grouped by kind, the best hit's group first; code is one group with the room of all of them.
  const groups = new Map();
  for (const hit of state.strong) {
    const title = GROUP_OF[hit.kind] || "Files";
    if (!groups.has(title)) groups.set(title, []);
    groups.get(title).push(hit);
  }
  const perGroup = state.isCode ? ROWS_PER_GROUP * 3 : ROWS_PER_GROUP;
  state.groups = [...groups].map(([title, rows]) => ({ title, rows: rows.slice(0, perGroup), total: rows.length }));
  if (!state.navigated) state.showWeaker = false;
  // Follow the top hit until you pick something with the arrow keys (the ask row is there, but never the default).
  const ids = rowIDs();
  const firstFile = ids.find((id) => id !== ASK);
  if (!state.navigated || !ids.includes(state.selection)) state.selection = firstFile ?? null;
  render();
}

function failed(error) {
  state.error = String(error);
  renderFooter();
}

function rowIDs() {
  return [
    ASK,
    ...state.groups.flatMap((group) => group.rows.map((hit) => hit.path)),
    ...(state.weaker.length ? [WEAKER] : []),
    ...(state.showWeaker ? state.weaker.map((hit) => hit.path) : []),
  ];
}

// MARK: Asking (the chat model over the index)

/// The ask row: the question as typed, answered by Qwen3 over the best matches. Return (or a double click) starts it.
function askRow() {
  const item = element("div", "row ask-row" + (state.selection === ASK ? " selected" : ""));
  item.setAttribute("role", "option");
  const icon = element("div", "ask-icon");
  icon.textContent = "✦";
  const text = element("div", "row-text");
  const title = element("div", "row-title");
  title.append(element("span", "name", "Ask CornerDesk"));
  const sub = element("div", "row-sub");
  // The question as typed, or a hint before anything is typed: the row is there from the panel's first frame.
  sub.textContent = state.text || "Ask about your files — type a question, then ↩";
  text.append(title, sub);
  item.append(icon, text);
  item.onclick = () => {
    state.selection = ASK;
    state.navigated = true;
    render();
  };
  item.ondblclick = startAsk;
  return item;
}

function startAsk() {
  if (state.ask) return;
  if (!state.text) {
    // Nothing typed yet: the row is a doorway — put the cursor back in the field.
    $query.focus();
    return;
  }
  if (!state.chatModel.installed) {
    // Qwen3 isn't on this computer yet: offer its one-time download (about 2.5 GB) instead of answering.
    state.ask = { tag: null, phase: "model", text: "", sources: [], done: true, missing: true };
    render();
    return;
  }
  const tag = `ask-${++askCount}`;
  state.ask = { tag, phase: "searching", text: "", sources: [], done: false };
  render();
  ask({ op: "ask", q: state.text, code: state.isCode, tag })
    .then((reply) => {
      if (!state.ask || state.ask.tag !== tag) return;
      state.ask.done = true;
      if (reply.missing_model) {
        state.ask.missing = true;
        state.ask.error = reply.error || null;
      } else {
        state.ask.answer = reply.answer || "";
        state.ask.sources = reply.sources || [];
        state.ask.stopped = reply.stopped === true;
      }
      render();
    })
    .catch((error) => {
      if (!state.ask || state.ask.tag !== tag) return;
      state.ask.done = true;
      state.ask.error = String(error);
      render();
    });
}

/// The field's mode switch (Search | Ask side by side, with a sliding pill): ask mode makes ↩ answer the question
/// (Qwen3); search mode makes it open the chosen result. A bubble pops out of the switch on every click.
function setMode(ask) {
  state.askMode = ask;
  $modeSwitch.classList.toggle("ask", ask);
  $modeSearch.setAttribute("aria-pressed", String(!ask));
  $modeAsk.setAttribute("aria-pressed", String(ask));
  $query.placeholder = ask
    ? "Ask about your files: “what did I pay the plumber in March?”…"
    : "Describe it: “payment error screenshot”, “zebra in a video”…";
  if (ask) $query.focus();
  if (state.phase !== "empty") renderFooter();
}

function modeClicked(ask) {
  $modeSwitch.classList.remove("pop");
  void $modeSwitch.offsetWidth;   // a reflow between the two, so the animation restarts on every click
  $modeSwitch.classList.add("pop");
  setMode(ask);
}

$modeSearch.addEventListener("click", () => modeClicked(false));
$modeAsk.addEventListener("click", () => modeClicked(true));

/// The chat model's one-time download, with its progress (the shell's "chat-model" events).
function downloadChatModel() {
  if (!state.ask) return;
  state.ask.phase = "downloading";
  state.ask.download = null;
  render();
  invoke("download_chat_model").catch((error) => {
    if (!state.ask) return;
    state.ask.phase = "model";
    state.ask.error = String(error);
    render();
  });
}

tauri.event.listen("chat-model", ({ payload }) => {
  if (!state.ask || state.ask.phase !== "downloading") return;
  state.ask.download = payload;
  if (payload.event === "done") {
    invoke("chat_model_state").then((state_) => { state.chatModel = state_; render(); }).catch(() => {});
  }
  render();
});

/// The answer in the preview pane: the question's status, the tokens as they arrive, the files it leaned on.
function renderAnswer() {
  const asked = state.ask;
  $preview.replaceChildren();
  const box = element("div", "answer");
  const head = element("div", "answer-head");
  const spark = element("span", "spark");
  spark.textContent = "✦";
  head.append(spark, element("strong", "", "CornerDesk"));
  const status = element("span", "answer-status");
  if (asked.missing && !asked.answer && asked.phase !== "downloading") {
    head.append(status);
    box.append(head);
    box.append(message("Qwen3 isn't on this computer yet",
      "It answers your questions from your files, and runs on this computer (nothing is uploaded). "
      + "It's a one-time download of about 2.5 GB."));
    if (asked.error) box.append(element("div", "answer-error", asked.error));
    const buttons = element("div", "buttons");
    const download = element("button", "", "Download Qwen3");
    download.onclick = downloadChatModel;
    buttons.append(download);
    box.append(buttons);
    $preview.append(box);
    return;
  }
  if (asked.phase === "downloading") {
    const progress = asked.download;
    const text = progress && progress.event === "progress"
      ? `${Math.round((100 * (progress.all_bytes ?? 0)) / Math.max(1, progress.all_total ?? 1))}%`
      : progress && progress.event === "verifying" ? "checking…" : "…";
    status.textContent = `Downloading Qwen3 ${text}`;
    head.append(status);
    box.append(head);
    $preview.append(box);
    return;
  }
  if (!asked.done) {
    status.textContent = asked.phase === "searching" ? "Looking through your files…"
      : asked.phase === "loading" ? "Waking Qwen3 up (first answer only)…" : "Answering…";
    head.append(status);
    box.append(head);
    const text = element("div", "answer-text");
    text.textContent = asked.text || "…";
    box.append(text);
    const buttons = element("div", "buttons");
    const stop = element("button", "", "Stop");
    stop.onclick = () => ask({ op: "ask_stop" }).catch(() => {});
    buttons.append(stop);
    box.append(buttons);
    $preview.append(box);
    return;
  }
  // Done: the whole answer, the files behind it, and how it ended.
  status.textContent = asked.stopped ? "Stopped" : asked.error ? "Couldn't answer" : "";
  head.append(status);
  box.append(head);
  if (asked.error && !asked.answer) {
    box.append(message("The answer didn't come through", asked.error));
  } else {
    const text = element("div", "answer-text");
    text.textContent = asked.answer || "(no answer)";
    box.append(text);
  }
  if (asked.sources.length) {
    const sources = element("div", "sources");
    sources.append(element("span", "sources-title", "From your files:"));
    for (const source of asked.sources) {
      const chip = element("button", "source-chip", nameOf(source.path));
      chip.title = source.path;
      chip.onclick = () => openResult({ path: source.path }).catch(failed);
      sources.append(chip);
    }
    box.append(sources);
  }
  $preview.append(box);
}

function selectedHit() {
  return [...state.strong, ...state.weaker].find((hit) => hit.path === state.selection) ?? null;
}

function move(step) {
  const ids = rowIDs();
  if (!ids.length) return;
  const index = ids.indexOf(state.selection);
  state.selection = ids[Math.max(0, Math.min(ids.length - 1, (index < 0 ? -1 : index) + step))];
  state.navigated = true;
  render();
}

function toggleWeaker() {
  state.showWeaker = !state.showWeaker;
  state.selection = WEAKER;
  render();
}

function openSelected() {
  const hit = selectedHit();
  if (hit) openResult(hit).catch(failed);
}

function revealSelected() {
  const hit = selectedHit();
  if (hit) invoke("reveal", { path: hit.path }).catch(failed);
}



// MARK: Drawing

/// The panel's height: the window's, or in a window that fills the screen the panel's own, whose place the shell is
/// told so that only the panel takes the pointer.
function fit() {
  if (!fillsScreen) {
    invoke("panel_height", { height: state.height }).catch(() => {});
    return;
  }
  $panel.style.height = `${state.height}px`;
  const { left, top, width, height } = $panel.getBoundingClientRect();
  invoke("panel_area", { x: left, y: top, width, height }).catch(() => {});
}

if (fillsScreen) {
  document.documentElement.classList.add("fills-screen");
  window.addEventListener("resize", fit);
  fit();
}

function render() {
  const empty = state.phase === "empty";
  // An answer gets the tall panel: it reads better than a squeezed one.
  const height = empty ? FIELD_HEIGHT : (state.ask || !$big.hidden) ? BIG_HEIGHT : PANEL_HEIGHT;
  if (height !== state.height) {
    state.height = height;
    fit();
  }
  $body.hidden = empty;
  $footer.hidden = empty;
  if (empty) return;
  renderList();
  renderPreview();
  renderFooter();
}

function renderList() {
  $list.replaceChildren();
  const nothing = !state.strong.length && !state.weaker.length;
  // The ask row leads, always — even before anything is typed, and even with no results (a question can be
  // answered where nothing matches well).
  $list.hidden = false;
  $list.append(askRow());
  if (nothing) return;
  for (const group of state.groups) {
    $list.append(element("div", "group-title", group.title));
    for (const hit of group.rows) $list.append(row(hit));

  }
  if (state.weaker.length) {
    const fold = element("div", "weaker" + (state.showWeaker ? " open" : "") + (state.selection === WEAKER ? " selected" : ""));
    fold.innerHTML = ICONS.chevron;
    const count = state.weaker.length;
    fold.append(state.showWeaker ? "Weaker matches" : `${count} weaker ${count === 1 ? "match" : "matches"}`);
    fold.onclick = toggleWeaker;
    $list.append(fold);
    if (state.showWeaker) for (const hit of state.weaker) $list.append(row(hit));
  }
  $list.querySelector(".selected")?.scrollIntoView({ block: "nearest" });
}

function row(hit) {
  const item = element("div", "row" + (state.selection === hit.path ? " selected" : ""));
  item.setAttribute("role", "option");
  item.append(thumbnail(hit));
  const text = element("div", "row-text");
  const title = element("div", "row-title");
  title.append(element("span", "name", nameOf(hit.path)));
  const place = placeOf(hit);
  if (place) title.append(element("span", "badge", place));
  const sub = element("div", "row-sub");
  // The words found, where keyword search found them; else where the file is.
  if (hit.excerpt && hit.excerpt.includes("«")) sub.innerHTML = marked(hit.excerpt);
  else sub.textContent = folderOf(hit);
  text.append(title, sub);
  // The PJ the mail carried, named beside it: a result says what it holds, not only where it is.
  if (hit.attachments && hit.attachments.length) {
    const shown = hit.attachments.slice(0, 3).join(", ");
    const more = hit.attachments.length > 3 ? ` +${hit.attachments.length - 3}` : "";
    text.append(element("div", "row-pj", `PJ · ${shown}${more}`));
  }
  item.append(text);
  item.onclick = () => {
    state.selection = hit.path;
    state.navigated = true;
    render();
  };
  item.ondblclick = openSelected;
  return item;
}

/// A picture of the file for its row: the picture itself, a video's frame at the moment, a PDF's page; else its
/// kind's icon. All come small from the helper (a full-size photo per row would cost the web view hundreds of MB).
function thumbnail(hit) {
  const pixels = Math.round(36 * (window.devicePixelRatio || 1));
  const what = renderOf(hit);
  if (!what) return kindIcon(hit.kind);
  const image = element("img", "thumb");
  image.alt = "";
  rendered(hit.path, what[0], what[1], pixels)
    .then((path) => { image.src = fileURL(path); })
    .catch(() => image.replaceWith(kindIcon(hit.kind)));
  return image;
}

function renderPreview() {
  if (state.ask) return renderAnswer();
  $preview.replaceChildren();
  if (!state.strong.length && !state.weaker.length) {
    if (state.isCode && !state.hasCode) {
      $preview.append(message("Code search is off", "Choose folders with code in Settings → Code, and CornerDesk finds "
        + "code by what it does."));
    } else if (state.phase === "codeHint") {
      $preview.append(message("Search your code", "Say what the code does, or type a name that's in it."));
    } else if (state.phase === "words") {
      // The words are in and the meaning results on their way (as on the Mac): no verdict yet.
      const box = element("div", "message");
      box.append(element("span", "", "Searching…"));
      $preview.append(box);
    } else if (state.indexing) {
      const { done, total } = state.indexing;
      $preview.append(message("Nothing yet", `Still indexing (${done} of ${total} files). Until a file is read, `
        + "CornerDesk finds it only by its name."));
    } else if (state.isCode) {
      $preview.append(message("No good matches in your code", "Try saying what the code does, or a name that's in it."));
    } else {
      $preview.append(message("No good matches", "Try what you'd see or hear in it, or words you remember from it."));
    }
    return;
  }
  if (state.selection === WEAKER) {
    const count = state.weaker.length;
    $preview.append(message(state.showWeaker ? "Weaker matches" : `${count} weaker ${count === 1 ? "match" : "matches"}`,
      "They match much less well than the results above. Press Return to " + (state.showWeaker ? "fold them away." : "show them.")));
    return;
  }
  const hit = selectedHit();
  if (!hit) return;
  $preview.append(picture(hit), facts(hit));
}

/// The big picture: the photo or screenshot, the frame at the moment (it plays from there), the page, what's heard
/// at the moment, or the passage that matched.
function picture(hit) {
  const frame = element("div", "picture");
  const image = element("img");
  image.alt = "";
  frame.append(image);
  switch (hit.kind) {
    case "image":
    case "screenshot":
      if (SHOWN_AS_IS.has(extensionOf(hit.path))) image.src = fileURL(hit.path);
      else rendered(hit.path, "image", null, 1024).then((path) => { image.src = fileURL(path); }).catch(() => {});
      return frame;
    case "pdf":
      rendered(hit.path, "pdf", hit.loc ?? 1, 1024).then((path) => { image.src = fileURL(path); }).catch(() => {});
      return frame;
    case "video": {
      // The frame at the moment, its time on it; a click plays the video from there.
      const at = hit.loc ?? 0;
      rendered(hit.path, "video", at, 1024).then((path) => { image.src = fileURL(path); }).catch(() => {});
      const moment = element("div", "moment");
      const play = element("div", "play");
      play.innerHTML = ICONS.play;
      moment.append(image, play, element("span", "at", clock(at)));
      frame.replaceChildren(moment);
      frame.onclick = () => {
        const video = element("video");
        video.src = `${fileURL(hit.path)}#t=${at}`;
        video.controls = true;
        video.autoplay = true;
        frame.replaceChildren(video);
      };
      return frame;
    }
    case "audio": {
      const audio = element("div", "audio-picture");
      audio.innerHTML = ICONS.audio;
      const player = element("audio");
      player.src = `${fileURL(hit.path)}#t=${hit.loc ?? 0}`;
      player.controls = true;
      player.preload = "metadata";
      audio.append(player);
      frame.replaceChildren(audio);
      return frame;
    }
    default: {
      const passage = element("div", "passage" + (hit.kind === "code" ? " code" : ""));
      passage.textContent = (hit.excerpt ?? "").replace(/[«»]/g, "");
      ask({ op: "text", segment: hit.segment_id, code: state.isCode })
        .then((reply) => { if (reply.text) passage.innerHTML = highlighted(reply.text, state.text); })
        .catch(() => {});
      return passage;
    }
  }
}

function facts(hit) {
  const box = element("div", "facts");
  box.append(element("div", "title", nameOf(hit.path)), element("div", "line", folderOf(hit)),
             element("div", "line", details(hit)));
  const reason = element("div", "reason");
  reason.innerHTML = ICONS.found;
  reason.append(element("span", "", reasonOf(hit)));
  box.append(reason);
  if (hit.excerpt && hit.excerpt.includes("«") && hit.kind !== "doc" && hit.kind !== "code") {
    const words = element("div", "reason-text");
    words.innerHTML = marked(hit.excerpt);
    box.append(words);
  }
  const buttons = element("div", "buttons");
  const open = element("button", "", "Open");
  open.onclick = openSelected;
  const reveal = element("button", "", `Show in ${FILE_MANAGER}`);
  reveal.onclick = revealSelected;
  buttons.append(open, reveal);
  box.append(buttons);
  return box;
}

function renderFooter() {
  const strong = state.strong.length, weaker = state.weaker.length;
  let summary;
  if (state.ask && !state.ask.done) summary = "Answering your question…";
  else if (state.ask && state.ask.done && state.ask.answer) summary = "Answered from your files";
  else if (state.error) summary = `CornerDesk's helper: ${state.error}`;
  else if (state.phase === "words") {
    summary = state.encoder === "starting" ? "Matching words; meaning search is warming up…" : "Matching words…";
  } else if (state.phase === "wordsOnly") summary = "Words only: meaning search isn't available";
  else if (state.phase === "codeHint") summary = "Searching your code";
  // Results while indexing (or before the model is in) may be missing some: that, where they're counted.
  else if (state.caveat && !state.isCode) summary = state.caveat;
  else summary = `${strong} ${strong === 1 ? "result" : "results"}` + (weaker ? ` · ${weaker} weaker` : "");
  $summary.textContent = summary;
  $keys.textContent = state.askMode
    ? "↩ Ask   Esc Stop   (the ✦ button switches back to search)"
    : `↩ Open/Ask   ${MOD}↩ Show in ${FILE_MANAGER}   ␣ Preview   ${MOD}⇧␣ Slide`;
}

// MARK: The big preview (Space, as Quick Look on the Mac)

const $big = element("div", "big");
$big.hidden = true;
document.getElementById("panel").append($big);

/// Space, once a result is chosen with the arrows or a click: the panel at its tallest with the result over all of
/// it, a video playing from its moment. Space or Esc puts it away; the arrows go on through the results under it.
function toggleBig() {
  if (!$big.hidden) return closeBig();
  $big.hidden = false;
  renderBig();
  render();
}

function closeBig() {
  if ($big.hidden) return;
  $big.hidden = true;
  $big.replaceChildren();   // its video or sound stops with it
  render();
}

function renderBig() {
  const hit = selectedHit();
  if (!hit) return closeBig();
  const head = element("div", "head");
  head.append(element("span", "name", nameOf(hit.path)));
  const place = placeOf(hit);
  if (place) head.append(element("span", "place", place));
  let view;
  if (hit.kind === "video") {
    view = element("video");
    view.src = `${fileURL(hit.path)}#t=${hit.loc ?? 0}`;
    view.controls = true;
    view.autoplay = true;
  } else {
    view = picture(hit);
  }
  const box = element("div", "view");
  box.append(view);
  $big.replaceChildren(head, box);
}

function message(title, text) {
  const box = element("div", "message");
  box.append(element("strong", "", title), element("span", "", text));
  return box;
}

// MARK: Keys and events

$query.addEventListener("input", queryChanged);
$query.addEventListener("compositionstart", () => {
  state.composing = true;
  clearTimeout(state.timer);
  ++state.generation;   // replies for the previous query must not interrupt conversion
});
$query.addEventListener("compositionend", () => {
  state.composing = false;
  queryChanged();
});

document.addEventListener("keydown", (event) => {
  if (state.composing || event.isComposing) return; // an input method is composing: its keys
  const modifier = isMac ? event.metaKey : event.ctrlKey;
  // Ctrl/Cmd+Shift+Space: slide the chosen document open to read it without opening the file —
  // it works while typing too (a plain Space there would only type a space). Space or Esc puts it away.
  if (event.key === " " && modifier && event.shiftKey) {
    event.preventDefault();
    if (state.selection && state.selection !== WEAKER) toggleBig();
    return;
  }
  switch (event.key) {
    case "Escape":
      event.preventDefault();
      if (state.ask && !state.ask.done) {
        // The first Escape stops the answer (it stays on screen); the next one closes the panel.
        ask({ op: "ask_stop" }).catch(() => {});
      } else if (!$big.hidden) closeBig();
      else invoke("hide_panel").catch(() => {});
      break;
    case " ":
      // After the arrows or a click: the big preview (or the weaker matches' fold). While typing: a space.
      if (event.altKey || event.shiftKey || modifier || !(state.navigated || !$big.hidden) || !state.selection) return;
      event.preventDefault();
      if (state.selection === WEAKER) toggleWeaker();
      else toggleBig();
      break;
    case "ArrowDown":
    case "ArrowUp":
      if (event.altKey || event.shiftKey || modifier) return;
      event.preventDefault();
      move(event.key === "ArrowDown" ? 1 : -1);
      if (!$big.hidden) {
        if (state.selection === WEAKER) closeBig();
        else renderBig();
      }
      break;
    case "Enter":
      event.preventDefault();
      closeBig();
      if (modifier) revealSelected();
      // Ask mode: ↩ answers the question as typed, wherever the selection is.
      else if (state.askMode && state.text) startAsk();
      else if (state.selection === ASK) startAsk();
      else if (state.selection === WEAKER) toggleWeaker();
      else openSelected();
      break;
    case "c":
    case "C":
      if (!modifier || event.altKey || event.shiftKey || state.selection === WEAKER) return;
      copyResult(event, selectedHit(), state.navigated);
      break;

  }
});

tauri.event.listen("panel-shown", () => {
  closeBig();
  // Like Spotlight: the last query, selected.
  $query.focus();
  $query.select();
  ask({ op: "prewarm" }).catch(() => {});
  invoke("chat_model_state").then((s) => { state.chatModel = s; }).catch(() => {});
});

tauri.event.listen("helper", ({ payload }) => {
  const { from, event } = payload;
  if (from === "search" && event.event === "encoder") {
    state.encoder = event.state;
    if (state.phase !== "empty") renderFooter();
  }
  // The question's pieces, as the helper makes them (only the question on screen counts).
  if (from === "search" && state.ask && state.ask.tag && event.tag === state.ask.tag) {
    if (event.event === "ask_state") {
      state.ask.phase = event.state;
      renderAnswer();
    } else if (event.event === "ask_token") {
      state.ask.text += event.token;
      renderAnswer();
    }
  }
});

/// Indexing and the model, from the shell: a badge beside the field while results may be incomplete ("Indexing 42%"),
/// as the Mac's panel has, with its progress as a ring.
function showState(app) {
  state.indexing = app.indexing || null;
  state.hasCode = app.hasCode !== false;
  state.caveat = app.caveat || null;
  $activity.hidden = !app.badge;
  if (app.badge) {
    const length = 2 * Math.PI * 4.6, done = Math.max(0.02, Math.min(1, app.progress ?? 0));
    $activity.innerHTML = app.progress == null ? "" : `<svg viewBox="0 0 12 12"><circle class="track" cx="6" cy="6" `
      + `r="4.6"/><circle class="done" cx="6" cy="6" r="4.6" stroke-dasharray="${(length * done).toFixed(2)} ${length.toFixed(2)}"/></svg>`;
    $activity.append(app.badge);
    $activity.title = app.line || "";
  }
  if (state.phase === "empty") return;
  renderFooter();
  if (!state.strong.length && !state.weaker.length) renderPreview();   // "Nothing yet": still indexing
}

tauri.event.listen("state", ({ payload }) => showState(payload));
invoke("app_state").then(showState).catch(() => {});

// Debug runs (--debug-query): type the query in, and once the meaning results and their pictures are in, report
// what the panel shows.
function debugSearch(query) {
  if (!query) return;
  debugPending = true;
  $query.value = query;
  queryChanged();
}
invoke("debug_query").then(debugSearch);
tauri.event.listen("debug-query", ({ payload }) => debugSearch(payload));   // after setup's first index

function report() {
  debugPending = false;
  // Dev snapshots (index.html?big): the selected result's big preview, as Space shows it.
  if (new URLSearchParams(location.search).has("big")) toggleBig();
  setTimeout(async () => {
    const big = $preview.querySelector("img, video, audio, .passage");
    const media = big && (big.tagName === "AUDIO" || big.tagName === "VIDEO");
    // A sound or a video plays through GStreamer on Linux: wait until it has read the file's metadata, or failed.
    if (media && big.readyState < 1 && !big.error) {
      await new Promise((resolve) => {
        big.addEventListener("loadedmetadata", resolve, { once: true });
        big.addEventListener("error", resolve, { once: true });
        setTimeout(resolve, 30000);
      });
    }
    const thumbs = [...$list.querySelectorAll("img.thumb")];
    invoke("debug_report", {
      report: {
        query: $query.value,
        phase: state.phase,
        groups: state.groups.map((group) => ({ title: group.title, rows: group.rows.map((hit) => nameOf(hit.path)) })),
        weaker: state.weaker.length,
        selected: state.selection && nameOf(state.selection),
        preview: big && {
          tag: big.tagName.toLowerCase(),
          loaded: big.tagName === "IMG" ? big.complete && big.naturalWidth > 0 : media ? big.readyState >= 1 : null,
          error: media && big.error ? big.error.code : null,
          size: big.tagName === "IMG" ? `${big.naturalWidth}x${big.naturalHeight}` : null,
          text: big.classList.contains("passage") ? big.textContent.slice(0, 80) : null,
        },
        thumbnails: `${thumbs.filter((image) => image.complete && image.naturalWidth > 0).length} of ${thumbs.length} drawn`,
        facts: [...$preview.querySelectorAll(".facts .title, .facts .line, .reason span")].map((node) => node.textContent),
        footer: [$summary.textContent, $keys.textContent],
      },
    }).catch(() => {});
  }, 1500);
}
