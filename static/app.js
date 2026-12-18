/* 内容工作台：总结、翻译、高光、字幕、画面、对话、章节、合集。 */

import {
  h, icon, fmt, srtStamp, fmtDate, safeName, loadJson, readError, parseSseBlock,
} from "./js/core.js?v=2";

const AI_KEY = "video2text.ai.config";

// 模型配置留在浏览器里。其它本地记录刷新后不要再出现。
for (let i = localStorage.length - 1; i >= 0; i -= 1) {
  const key = localStorage.key(i);
  if (key && key.startsWith("video2text.") && key !== AI_KEY) localStorage.removeItem(key);
}
sessionStorage.clear();

function newSpaceId() {
  const bytes = new Uint8Array(32);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}
const spaceId = newSpaceId();
let historyItems = [];
let panes = { side: false, doc: false };
const summaryEdits = {};
const lineEdits = {};
const chats = {};
const collectionChats = {};

const state = {
  view: "home",
  token: 0,
  url: "",
  ignoreCache: false,
  content: null,
  sentences: [],
  summary: "",
  summaryEdit: null,
  editing: false,
  chapters: [],
  chapterDetail: null,
  chapterMode: "timeline",
  focus: "",
  highlights: null,
  shots: [],
  polish: null,
  scriptMode: "raw",
  scriptEdit: false,
  onlyTrans: false,
  lang: "en",
  tab: "summary",
  messages: [],
  chatBusy: false,
  statusText: "",
  statusKind: "",
  pct: null,
  busy: {},
  progress: "",
  error: "",
  time: 0,
  collections: [],
  collection: null,
  collectionMessages: [],
  health: null,
  series: null,
  picker: null,
  creating: false,
  selecting: false,
  selected: new Set(),
  renaming: "",
};

const jobs = {};
const $ = (id) => document.getElementById(id);

function aiPayload() {
  const cfg = loadJson(AI_KEY, {});
  const ai = {};
  if (cfg.baseUrl) ai.baseUrl = cfg.baseUrl;
  if (cfg.apiKey) ai.apiKey = cfg.apiKey;
  if (cfg.model) ai.model = cfg.model;
  return Object.keys(ai).length ? ai : null;
}

function withAi(body) {
  const ai = aiPayload();
  if (ai) body.ai = ai;
  return body;
}

function toast(message, href, label) {
  const box = $("toast");
  const hold = typeof href === "number" ? href : (href ? 12000 : 3200);
  box.replaceChildren(h("span", { text: message }));
  if (typeof href === "string" && href) box.append(h("a", { href, target: "_blank", rel: "noreferrer", text: label || "打开" }));
  box.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => {
    box.hidden = true;
  }, hold);
}

function job(name) {
  jobs[name]?.abort();
  const ctrl = new AbortController();
  jobs[name] = ctrl;
  return ctrl.signal;
}

function jobFor(url, name) {
  const key = `${normalizeInput(url)}|${name}`;
  jobs[key]?.abort();
  const ctrl = new AbortController();
  jobs[key] = ctrl;
  return ctrl.signal;
}

function abortAll() {
  for (const ctrl of Object.values(jobs)) ctrl.abort();
}

// 这一页里打开过的视频。切到首页或合集时不把进行中的总结掐掉，回来直接接着看。
const sessions = new Map();

function blankSession(url) {
  return {
    url,
    token: 0,
    content: null,
    sentences: [],
    summary: "",
    chapters: [],
    chapterDetail: null,
    highlights: null,
    shots: [],
    polish: null,
    messages: [],
    statusText: "",
    statusKind: "",
    pct: null,
    error: "",
    busy: {},
    tab: "summary",
    series: null,
  };
}

function sessionOf(url) {
  const key = normalizeInput(url);
  let saved = sessions.get(key);
  if (!saved) {
    saved = blankSession(key);
    sessions.set(key, saved);
  }
  return saved;
}

function rememberSession(saved, url) {
  const key = normalizeInput(url);
  if (key) sessions.set(key, saved);
}

function showing(saved) {
  return state.view === "video" && state.url === saved.url && state.token === saved.token;
}

function showSession(saved, options = {}) {
  const same = state.view === "video" && state.url === saved.url && state.token === saved.token;
  state.view = "video";
  state.collection = null;
  state.url = saved.url;
  state.token = saved.token;
  state.content = saved.content;
  state.sentences = saved.sentences;
  state.summary = saved.summary;
  state.chapters = saved.chapters;
  state.chapterDetail = saved.chapterDetail;
  state.highlights = saved.highlights;
  state.shots = saved.shots;
  state.polish = saved.polish;
  state.messages = chats[saved.url] ? chats[saved.url].slice() : saved.messages.slice();
  state.statusText = saved.statusText;
  state.statusKind = saved.statusKind;
  state.pct = saved.pct;
  state.error = saved.error;
  state.busy = saved.busy;
  state.tab = saved.tab || "summary";
  state.series = saved.series;
  state.summaryEdit = Object.prototype.hasOwnProperty.call(summaryEdits, saved.url) ? summaryEdits[saved.url] : null;
  state.editing = false;
  if (options.push !== false) setUrlParam(saved.url);
  if (!same) enterVideo();
  else {
    paintMeta();
    paintPlayer();
    paintChat();
    paintSuggest();
    paintTabs();
    paintTools();
    paintDoc();
  }
}

function reusable(saved) {
  if (!saved) return false;
  if (saved.busy.transcript || saved.busy.summary) return true;
  return saved.sentences.length > 0 || !!saved.summary;
}

function captureVisible() {
  if (state.view !== "video" || !state.url) return;
  const saved = sessions.get(normalizeInput(state.url));
  if (!saved || saved.token !== state.token) return;
  saved.content = state.content;
  saved.sentences = state.sentences;
  saved.summary = state.summary;
  saved.chapters = state.chapters;
  saved.chapterDetail = state.chapterDetail;
  saved.highlights = state.highlights;
  saved.shots = state.shots;
  saved.polish = state.polish;
  saved.messages = state.messages.slice();
  saved.series = state.series;
  saved.tab = state.tab;
  saved.statusText = state.statusText;
  saved.statusKind = state.statusKind;
  saved.pct = state.pct;
  saved.error = state.error;
}

async function api(path, options = {}) {
  const res = await fetch(path, {
    ...options,
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", "X-Space": spaceId, ...(options.headers || {}) },
  });
  if (!res.ok) throw new Error(await readError(res));
  if (res.status === 204) return null;
  const text = await res.text();
  return text ? JSON.parse(text) : null;
}

async function sse(path, body, onEvent, signal) {
  const res = await fetch(path, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", "X-Space": spaceId },
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok) throw new Error(await readError(res));
  if (!res.body) throw new Error("浏览器不支持流式响应");
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buf = "";
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      const parts = buf.split(/\r?\n\r?\n/);
      buf = parts.pop() || "";
      for (const block of parts) {
        const parsed = parseSseBlock(block);
        if (!parsed) continue;
        if (parsed.event === "error") throw new Error(parsed.data.message || "处理失败");
        onEvent(parsed.event, parsed.data);
      }
    }
  } finally {
    reader.releaseLock();
  }
}

function normalizeInput(raw) {
  const text = String(raw || "").trim();
  if (/^BV[0-9A-Za-z]{10}$/.test(text)) return `https://www.bilibili.com/video/${text}`;
  return text;
}

function bvidOf(url, videoId) {
  const matched = String(url || "").match(/BV[0-9A-Za-z]{10}/);
  if (matched) return matched[0];
  return /^BV[0-9A-Za-z]{10}$/.test(videoId || "") ? videoId : "";
}

function pageFrom(url) {
  const matched = String(url || "").match(/[?&]p=(\d+)/);
  const page = matched ? Number(matched[1]) : 1;
  return page > 0 ? page : 1;
}

function isDouyin() {
  const platform = state.content?.platform || "";
  if (platform === "douyin") return true;
  return /douyin\.com/i.test(state.url || "");
}

function awemeIdOf(url, videoId) {
  const matched = String(url || "").match(/(?:\/video\/|modal_id=)(\d{10,})/);
  if (matched) return matched[1];
  return /^\d{10,}$/.test(String(videoId || "")) ? String(videoId) : "";
}

function playerSrc(url, time) {
  const t = Math.max(0, Math.floor(Number(time) || 0));
  if (isDouyin()) {
    const id = awemeIdOf(url, state.content?.videoId);
    if (!id) return "";
    return `https://www.douyin.com/video/${id}${t > 0 ? `?t=${t}` : ""}`;
  }
  const bvid = bvidOf(url, state.content?.videoId);
  if (!bvid) return "";
  const page = (String(url).match(/[?&]p=(\d+)/) || [])[1] || "1";
  return `https://player.bilibili.com/player.html?bvid=${bvid}&page=${page}&high_quality=1&danmaku=0&autoplay=${t > 0 ? 1 : 0}&t=${t}`;
}

function durationOf() {
  const fromMeta = Number(state.content?.duration) || 0;
  const fromLine = state.sentences.length ? state.sentences[state.sentences.length - 1].end : 0;
  return Math.max(fromMeta, fromLine);
}

function displaySummary() {
  return state.summaryEdit != null ? state.summaryEdit : state.summary;
}

function applyLineEdits() {
  const edits = lineEdits[state.url] || {};
  state.sentences.forEach((line, index) => {
    if (typeof edits[index] === "string") line.text = edits[index];
  });
}

function saveLineEdit(index, text) {
  if (!lineEdits[state.url]) lineEdits[state.url] = {};
  lineEdits[state.url][index] = text;
  if (state.sentences[index]) state.sentences[index].text = text;
}

function trimHistory(list) {
  const pinned = list.filter((item) => item.pinned).sort((a, b) => (b.pinAt || 0) - (a.pinAt || 0));
  const rest = list.filter((item) => !item.pinned).sort((a, b) => (b.at || 0) - (a.at || 0));
  return [...pinned, ...rest].slice(0, 20);
}

function loadHistory() {
  return trimHistory(historyItems);
}

function saveHistory(list) {
  historyItems = trimHistory(list);
  paintSide();
}

function patchHistory(url, patch) {
  saveHistory(historyItems.map((item) => (item.url === url ? { ...item, ...patch } : item)));
}

function dropHistory(url) {
  saveHistory(historyItems.filter((item) => item.url !== url));
}

function remember(content) {
  if (!content?.url) return;
  const prev = historyItems.find((item) => item.url === content.url);
  const list = historyItems.filter((item) => item.url !== content.url);
  list.unshift({
    url: content.url,
    title: prev?.renamed ? (prev.title || content.title || content.url) : (content.title || content.url),
    renamed: !!prev?.renamed,
    author: content.author || "",
    cover: content.cover || "",
    duration: content.duration || 0,
    at: Date.now(),
    pinned: !!prev?.pinned,
    pinAt: prev?.pinAt || 0,
  });
  saveHistory(list);
}

function commitRename(url, raw) {
  if (paintingSide || state.renaming !== url) return;
  state.renaming = "";
  const name = String(raw || "").trim();
  const item = historyItems.find((row) => row.url === url);
  if (!name || !item || item.title === name) {
    paintSide();
    return;
  }
  patchHistory(url, { title: name, renamed: true });
}

function setUrlParam(url) {
  const next = new URL(location.href);
  if (url) next.searchParams.set("url", url);
  else next.searchParams.delete("url");
  history.pushState({ url: url || "" }, "", next);
  document.title = state.content?.title ? `${state.content.title} · 视频转文字` : "视频转文字";
}

function setStatus(text, kind, pct) {
  state.statusText = text || "";
  state.statusKind = kind || "";
  if (kind === "run" && pct != null && Number.isFinite(Number(pct))) {
    const next = Math.min(100, Math.max(0, Number(pct)));
    state.pct = state.pct == null ? next : Math.max(state.pct, next);
  }
  if (kind !== "run") state.pct = null;
  const pill = $("status-pill");
  if (pill) {
    pill.textContent = state.statusText || (state.summary ? "总结完成" : "待总结");
    pill.className = `pill ${state.statusKind || (state.summary ? "ok" : "")}`;
  }
  paintLoad();
}

function paintLoad() {
  const meta = $("meta");
  if (!meta) return;
  const show = state.statusKind === "run";
  let box = $("load");
  if (!show) {
    box?.remove();
    return;
  }
  if (!box) {
    box = h("div", { id: "load", class: "load" });
    box.append(
      h("div", { id: "load-track", class: "progress" }, h("span", { id: "load-bar" })),
      h("p", { id: "load-label", class: "hint" }),
    );
    meta.append(box);
  }
  const track = $("load-track");
  const bar = $("load-bar");
  const label = $("load-label");
  if (state.pct == null) {
    track.className = "progress indet";
    bar.style.width = "";
  } else {
    track.className = "progress";
    bar.style.width = `${state.pct}%`;
  }
  const msg = state.statusText || "正在处理…";
  if (label) label.textContent = state.pct == null ? msg : `${msg} ${Math.round(state.pct)}%`;
}

function appendPlain(text, parent) {
  const source = String(text || "").replace(/\*\*/g, "");
  if (source) parent.append(source);
}

function textWithTimes(text, parent) {
  const re = /\[(\d{1,2}):(\d{2})(?::(\d{2}))?\]/g;
  let last = 0;
  let match;
  const source = String(text || "");
  while ((match = re.exec(source))) {
    if (match.index > last) appendPlain(source.slice(last, match.index), parent);
    const sec = match[3] != null
      ? Number(match[1]) * 3600 + Number(match[2]) * 60 + Number(match[3])
      : Number(match[1]) * 60 + Number(match[2]);
    parent.append(h("button", { type: "button", class: "ts", "data-act": "seek", "data-t": sec, text: match[0] }));
    last = match.index + match[0].length;
  }
  if (last < source.length) appendPlain(source.slice(last), parent);
}

function renderMarkdownLine(line, root, st) {
  const heading = /^(#{1,4})\s+(.*)$/.exec(line);
  if (heading) {
    st.list = null;
    st.tagMode = heading[2].trim() === "标签";
    const node = h(heading[1].length <= 2 ? "h3" : "h4");
    textWithTimes(heading[2], node);
    root.append(node);
    return;
  }
  if (st.tagMode && line.trim()) {
    const wrap = h("div", { class: "tags" });
    for (const tag of line.split(/[\s,，、#]+/).filter(Boolean)) {
      wrap.append(h("span", { class: "tag", text: `#${tag}` }));
    }
    root.append(wrap);
    st.tagMode = false;
    return;
  }
  const item = /^\s*[-*]\s+(.*)$/.exec(line);
  if (item) {
    if (!st.list || st.list.tagName !== "UL") {
      st.list = h("ul");
      root.append(st.list);
    }
    const li = h("li");
    textWithTimes(item[1], li);
    st.list.append(li);
    return;
  }
  const ordered = /^\s*\d+[.)]\s+(.*)$/.exec(line);
  if (ordered) {
    if (!st.list || st.list.tagName !== "OL") {
      st.list = h("ol");
      root.append(st.list);
    }
    const li = h("li");
    textWithTimes(ordered[1], li);
    st.list.append(li);
    return;
  }
  if (!line.trim()) {
    st.list = null;
    return;
  }
  st.list = null;
  const p = h("p");
  textWithTimes(line, p);
  root.append(p);
}

function renderMarkdown(markdown, root) {
  const st = { list: null, tagMode: false };
  for (const line of String(markdown || "").split("\n")) renderMarkdownLine(line, root, st);
}

function markdownSnapshot(root, st) {
  return {
    childCount: root.childNodes.length,
    list: st.list,
    listCount: st.list && st.list.isConnected ? st.list.childNodes.length : 0,
  };
}

function restoreMarkdown(root, snap) {
  while (root.childNodes.length > snap.childCount) root.lastChild.remove();
  if (snap.list && snap.list.isConnected) {
    while (snap.list.childNodes.length > snap.listCount) snap.list.lastChild.remove();
  }
}

// 流式总结只补上新写完的行。最后一行还没换行，单独重画，避免每来一个字就清空全文。
function syncMarkdown(root, text) {
  const next = String(text || "");
  const prev = root._mdText || "";
  if (next === prev) return;
  if (!next.startsWith(prev)) {
    root.replaceChildren();
    root._mdText = "";
    root._mdComplete = 0;
    root._mdState = { list: null, tagMode: false };
    root._mdSnap = null;
  }
  if (root._mdSnap) restoreMarkdown(root, root._mdSnap);
  const lines = next.split("\n");
  const completeCount = Math.max(0, lines.length - 1);
  let start = root._mdComplete || 0;
  if (start > completeCount) {
    root.replaceChildren();
    root._mdComplete = 0;
    root._mdState = { list: null, tagMode: false };
    root._mdSnap = null;
    start = 0;
  }
  const st = root._mdState || { list: null, tagMode: false };
  root._mdState = st;
  for (let i = start; i < completeCount; i += 1) renderMarkdownLine(lines[i], root, st);
  root._mdComplete = completeCount;
  root._mdSnap = markdownSnapshot(root, st);
  if (lines[completeCount]) {
    renderMarkdownLine(lines[completeCount], root, { list: st.list, tagMode: st.tagMode });
  }
  root._mdText = next;
}

let summaryFrame = 0;
let summaryToken = 0;
function scheduleSummaryPaint(token) {
  if (token !== state.token) return;
  if (summaryFrame) return;
  summaryFrame = requestAnimationFrame(() => {
    summaryFrame = 0;
    if (token !== state.token || state.tab !== "summary" || state.editing) return;
    const body = $("doc-body");
    const root = document.getElementById("summary-md");
    if (!body || !root) {
      paintDoc();
      return;
    }
    const near = body.scrollHeight - body.scrollTop - body.clientHeight < 80;
    syncMarkdown(root, displaySummary());
    if (near) body.scrollTop = body.scrollHeight;
  });
}

function questionsFrom(markdown) {
  const parts = String(markdown || "").split(/^##\s+/m);
  const think = parts.find((part) => part.startsWith("思考"));
  if (!think) return [];
  const found = [];
  for (const line of think.split("\n")) {
    const text = line.replace(/^[-*\d.)\s]+/, "").trim();
    if (/[？?]$/.test(text) && text.length <= 80) found.push(text);
  }
  return found.slice(0, 4);
}

function tagsFrom(markdown) {
  const parts = String(markdown || "").split(/^##\s+/m);
  const block = parts.find((part) => part.startsWith("标签"));
  if (!block) return [];
  const line = block.split("\n").slice(1).find((item) => item.trim()) || "";
  return line.split(/[\s,，、#]+/).filter(Boolean).slice(0, 8);
}

function parseSections(markdown) {
  const sections = [];
  let current = null;
  for (const line of String(markdown || "").split("\n")) {
    const heading = /^##\s+(.*)$/.exec(line);
    if (heading) {
      current = { title: heading[1].replace(/\[[^\]]+\]/g, "").trim(), items: [] };
      sections.push(current);
      continue;
    }
    const item = /^\s*[-*]\s+(.*)$/.exec(line) || /^\s*\d+[.)]\s+(.*)$/.exec(line);
    if (current && item) current.items.push(item[1].trim());
  }
  return sections.filter((section) => section.title);
}

function outlineChapters() {
  if (state.chapterDetail?.chapters?.length) return state.chapterDetail.chapters;
  if (state.chapters.length) return state.chapters;
  const contentChapters = state.content?.chapters;
  if (Array.isArray(contentChapters) && contentChapters.length) return contentChapters;
  const total = durationOf();
  if (total < 30 || !state.sentences.length) return [];
  const count = Math.min(8, Math.max(3, Math.round(total / 120)));
  const size = total / count;
  const rows = [];
  for (let i = 0; i < count; i++) {
    const start = Math.round(i * size);
    const end = Math.round((i + 1) * size);
    const line = state.sentences.find((item) => item.start >= start);
    rows.push({
      start,
      end,
      title: line ? line.text.slice(0, 18) : `片段 ${i + 1}`,
      summary: "",
      rough: true,
    });
  }
  return rows;
}

function sampleTimes() {
  const chapters = outlineChapters().filter((item) => !item.rough);
  if (chapters.length) return chapters.map((item) => Number(item.start) || 0).slice(0, 8);
  const total = durationOf();
  if (total <= 0) return [];
  const count = Math.min(8, Math.max(4, Math.round(total / 150)));
  return Array.from({ length: count }, (_, i) => Math.round((total * (i + 0.5)) / count));
}

function resetVideo() {
  state.content = null;
  state.sentences = [];
  state.summary = "";
  state.summaryEdit = null;
  state.editing = false;
  state.chapters = [];
  state.chapterDetail = null;
  state.highlights = null;
  state.shots = [];
  state.polish = null;
  state.scriptMode = "raw";
  state.scriptEdit = false;
  state.onlyTrans = false;
  state.tab = "summary";
  state.messages = [];
  state.chatBusy = false;
  state.busy = {};
  state.progress = "";
  state.pct = null;
  state.error = "";
  state.time = 0;
  state.series = null;
  state.statusText = "正在解析视频…";
  state.statusKind = "run";
}

let paintingSide = false;
function loadPanes() {
  return panes;
}

function savePanes(next) {
  panes = { side: !!next.side, doc: !!next.doc };
}

function paneToggle(kind, collapsed) {
  const button = h("button", {
    type: "button",
    class: `pane-toggle ${kind}-toggle`,
    "data-act": kind === "side" ? "toggle-side" : "toggle-doc",
  });
  button.textContent = collapsed ? "复原" : (kind === "side" ? "‹" : "›");
  button.title = collapsed ? (kind === "side" ? "复原侧栏" : "复原文稿") : (kind === "side" ? "收起侧栏" : "收起文稿");
  button.setAttribute("aria-label", button.title);
  button.setAttribute("aria-expanded", collapsed ? "false" : "true");
  return button;
}

function applyPanes() {
  const panes = loadPanes();
  const app = $("app");
  if (app) app.classList.toggle("side-off", panes.side);
  document.querySelector(".workspace")?.classList.toggle("doc-off", panes.doc);
  document.querySelectorAll(".side-toggle").forEach((button) => {
    button.replaceWith(paneToggle("side", panes.side));
  });
  document.querySelectorAll(".doc-toggle").forEach((button) => {
    button.replaceWith(paneToggle("doc", panes.doc));
  });
}

function paintSide() {
  paintingSide = true;
  const history = loadHistory();
  const panes = loadPanes();
  const side = h("aside", { class: "side" });
  side.append(
    paneToggle("side", panes.side),
    h("div", { class: "brand" }, h("div", { class: "logo", text: "文" }), "视频转文字"),
    h("button", { class: "nav-btn", type: "button", "data-act": "home", text: "新总结" }),
  );
  const scroll = h("div", { class: "side-scroll" });
  const label = h("div", { class: "side-label" }, "合集");
  label.append(h("button", { class: "text-btn", type: "button", "data-act": "toggle-create", text: "新建" }));
  scroll.append(label);
  if (state.creating) {
    scroll.append(
      h("form", { class: "inline-create", "data-act": "create-collection" },
        h("input", { name: "name", placeholder: "合集名称", maxlength: "40" }),
        h("button", { class: "primary", type: "submit", text: "创建" })),
    );
  }
  if (!state.collections.length) scroll.append(h("div", { class: "side-item" }, h("span", { text: "这一页还没有合集" })));
  for (const item of state.collections) {
    const active = state.collection?.id === item.id;
    const row = h("div", { class: `side-row${active ? " on" : ""}` });
    row.append(
      h("button", {
        class: "side-item",
        type: "button",
        "data-act": "open-collection",
        "data-id": item.id,
      }, h("b", { text: item.name }), h("span", { text: `${item.itemCount || 0} 个视频` })),
      h("button", {
        type: "button",
        class: "side-more",
        "data-act": "collection-menu",
        "data-pop": `col:${item.id}`,
        "data-id": item.id,
        "data-name": item.name || "",
        title: "更多",
        "aria-label": "更多",
        text: "…",
      }),
    );
    scroll.append(row);
  }
  scroll.append(h("div", { class: "side-label" }, "最近"));
  if (state.selecting) {
    const count = state.selected.size;
    scroll.append(h("div", { class: "select-bar" },
      h("span", { text: `已选 ${count}` }),
      h("button", { class: "text-btn", type: "button", "data-act": "history-select-all", text: "全选" }),
      h("button", { class: "text-btn", type: "button", "data-act": "history-select-none", text: "全不选" }),
      h("button", {
        class: "text-btn",
        type: "button",
        "data-act": "history-download-selected",
        disabled: count ? null : "disabled",
        text: "下载",
      }),
      h("button", { class: "text-btn", type: "button", "data-act": "history-select-done", text: "完成" })));
  }
  if (!history.length) scroll.append(h("div", { class: "side-item" }, h("span", { text: "这一页打开过的视频" })));
  for (const item of history) {
    const active = state.url === item.url && state.view === "video";
    const row = h("div", { class: `side-row${active ? " on" : ""}` });
    if (state.selecting) {
      row.append(h("button", {
        type: "button",
        class: `side-check${state.selected.has(item.url) ? " on" : ""}`,
        "data-act": "history-toggle",
        "data-url": item.url,
        "aria-label": "选择",
        "aria-pressed": state.selected.has(item.url) ? "true" : "false",
      }));
    }
    if (state.renaming === item.url) {
      const input = h("input", { class: "side-rename", maxlength: "80", "aria-label": "重命名" });
      input.value = item.title || item.url;
      input.addEventListener("keydown", (event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          commitRename(item.url, input.value);
        } else if (event.key === "Escape") {
          event.preventDefault();
          state.renaming = "";
          paintSide();
        }
      });
      input.addEventListener("blur", () => {
        const url = item.url;
        const value = input.value;
        setTimeout(() => commitRename(url, value), 0);
      });
      row.append(input);
    } else {
      const title = h("b");
      if (item.pinned) title.append(h("span", { class: "pin-mark", "aria-hidden": "true", text: "★" }));
      title.append(item.title || item.url);
      row.append(h("button", {
        class: "side-item",
        type: "button",
        "data-act": state.selecting ? "history-toggle" : "open-history",
        "data-url": item.url,
      }, title, h("span", { text: [item.author, fmt(item.duration)].filter(Boolean).join(" · ") })));
      if (!state.selecting) {
        row.append(h("button", {
          type: "button",
          class: "side-more",
          "data-act": "history-menu",
          "data-pop": `hist:${item.url}`,
          "data-url": item.url,
          title: "更多",
          "aria-label": "更多",
          text: "…",
        }));
      }
    }
    scroll.append(row);
  }
  side.append(scroll);
  const model = loadJson(AI_KEY, {}).model || state.health?.model || "默认模型";
  side.append(h("div", { class: "side-foot" },
    h("div", { class: "model-name", text: `模型 ${model}` }),
    h("button", { class: "icon-btn", type: "button", "data-act": "settings", title: "模型设置", text: "⚙" })));
  const host = $("app");
  const old = host.querySelector(".side");
  if (old) old.replaceWith(side);
  else host.prepend(side);
  paintingSide = false;
  const rename = side.querySelector(".side-rename");
  if (rename) {
    rename.focus();
    rename.select();
  } else {
    side.querySelector("form input")?.focus();
  }
  applyPanes();
  bindScrollShadow(side.querySelector(".side-scroll"));
}

function rise(node, delay) {
  node.classList.add("rise");
  if (delay) node.style.animationDelay = delay;
  return node;
}

function paintHome() {
  state.view = "home";
  state.collection = null;
  const main = h("main", { id: "main" });
  const form = h("form", { class: "composer", id: "url-form" },
    h("textarea", {
      id: "url-input",
      rows: "1",
      placeholder: "粘贴链接或一次粘贴多条。哔哩哔哩多分集会列出全部选集",
      spellcheck: "false",
      autocomplete: "off",
      autocapitalize: "off",
      autocorrect: "off",
      translate: "no",
    }),
    h("button", { class: "primary", type: "submit", text: "提取文字" }));
  const pills = h("div", { class: "pills" },
    h("span", { class: "pill-lite", text: "全文总结" }),
    h("span", { class: "pill-lite", text: "原文翻译" }),
    h("span", { class: "pill-lite", text: "高光笔记" }),
    h("span", { class: "pill-lite", text: "字幕脚本" }),
    h("span", { class: "pill-lite", text: "画面分析" }));
  main.append(h("section", { class: "home" }, h("div", { class: "hero" },
    rise(h("h1", null, "视频链接，", h("em", { text: "逐句成文。" })), "0.02s"),
    rise(h("p", { class: "lead", text: "粘贴链接，得到全文总结、章节、字幕脚本、翻译、高光笔记和画面。多分集可以整份提取或下载。" }), "0.08s"),
    rise(form, "0.14s"),
    rise(h("div", { class: "checks" },
      h("label", null, h("input", { type: "checkbox", id: "ignore-cache", checked: state.ignoreCache ? "checked" : null }), "忽略缓存"),
      h("span", { text: "字幕优先，没有字幕时本地转写" })), "0.2s"),
    rise(pills, "0.26s"))));
  $("app").querySelector("#main")?.replaceWith(main) || $("app").append(main);
  const input = form.querySelector("#url-input");
  if (input) input.value = state.url || "";
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    state.ignoreCache = $("ignore-cache").checked;
    submitComposer($("url-input").value);
  });
  input?.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      form.requestSubmit();
    }
  });
  // 哔哩哔哩复制出来的剪贴板常带一大段 HTML。默认粘贴会让浏览器去解析它，页面会卡死。
  // 这里只收纯文本。高度放到下一帧再量，避免和布局互相触发。
  let resize = 0;
  const fit = () => {
    input.style.height = "0px";
    input.style.height = `${Math.min(input.scrollHeight, 140)}px`;
  };
  input?.addEventListener("paste", (event) => {
    const text = event.clipboardData?.getData("text/plain");
    if (!text) return;
    event.preventDefault();
    const start = input.selectionStart ?? input.value.length;
    const end = input.selectionEnd ?? start;
    input.setRangeText(text, start, end, "end");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  input?.addEventListener("input", () => {
    cancelAnimationFrame(resize);
    resize = requestAnimationFrame(fit);
  });
}

function mountVideo() {
  const main = h("main", { id: "main", class: "workspace" });
  const stage = rise(h("section", { class: "stage" }), "0.04s");
  stage.append(
    h("div", { class: "player", id: "player" },
      h("iframe", { id: "player-frame", allow: "autoplay; fullscreen", allowfullscreen: "true", referrerpolicy: "no-referrer" }),
      h("video", { id: "player-video", controls: "controls", playsinline: "true", preload: "metadata", hidden: "hidden" }),
      h("img", { id: "player-fallback", alt: "", hidden: "hidden", referrerpolicy: "no-referrer" })),
    h("div", { class: "meta", id: "meta" }),
    h("section", { class: "chat" },
      h("div", { class: "chat-log", id: "chat-log" }),
      h("div", { class: "suggest", id: "suggest" }),
      h("form", { class: "chat-form", id: "chat-form" },
        h("textarea", { id: "chat-input", rows: "1", placeholder: "嗨！请问你想知道点什么？" }),
        h("button", { class: "send", type: "submit", title: "发送", text: "↑" }))));
  const doc = rise(h("section", { class: "doc" },
    paneToggle("doc", loadPanes().doc),
    h("div", { class: "tabs", id: "tabs" }),
    h("div", { id: "tools" }),
    h("div", { class: "doc-body", id: "doc-body" })), "0.1s");
  main.append(stage, doc);
  $("app").querySelector("#main")?.replaceWith(main) || $("app").append(main);
  $("chat-form").addEventListener("submit", (event) => {
    event.preventDefault();
    sendChat($("chat-input").value);
  });
  $("chat-input").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      sendChat(event.target.value);
    }
  });
  paintMeta();
  paintPlayer();
  $("player-video")?.addEventListener("error", () => {
    const video = $("player-video");
    if (!video?.dataset.src || video.hidden || isDouyin()) return;
    const failed = video.dataset.src;
    video.dataset.src = "";
    video.removeAttribute("src");
    video.hidden = true;
    const frame = $("player-frame");
    if (frame) frame.dataset.fallback = failed;
    showEmbed(state.time, true);
  });
  paintChat();
  paintSuggest();
  paintTabs();
  paintTools();
  paintDoc();
  applyPanes();
  bindScrollShadow($("doc-body"));
  bindScrollShadow($("chat-log"));
  moveTabIndicator();
}

function paintMeta() {
  const meta = $("meta");
  if (!meta) return;
  const content = state.content || {};
  meta.replaceChildren();
  meta.append(h("h2", { text: content.title || "正在读取视频…" }));
  const row = h("div", { class: "meta-row" });
  if (content.author) {
    row.append(h("span", { class: "avatar", text: content.author.slice(0, 1) }), content.author);
  }
  const bits = [
    content.duration ? fmt(content.duration) : "",
    state.sentences.length ? `${state.sentences.length} 句` : "",
    content.subtitleSource === "bilibili" ? "B 站字幕" : content.subtitleSource ? "语音识别" : "",
    fmtDate(content.publishedDate),
    content.videoId || "",
  ].filter(Boolean);
  if (bits.length) row.append(h("span", { text: bits.join(" · ") }));
  const seriesCount = seriesCountFor(state.url);
  if (seriesCount > 1) {
    row.append(h("button", { type: "button", class: "text-btn", "data-act": "open-series", text: `选集 ${seriesCount}` }));
  }
  meta.append(row);
  if (content.seriesTitle && content.seriesTitle !== content.title) {
    meta.append(h("p", { class: "hint", text: content.seriesTitle }));
  }
  const tags = tagsFrom(displaySummary());
  if (tags.length) {
    const wrap = h("div", { class: "tags" });
    tags.forEach((tag) => wrap.append(h("span", { class: "tag", text: `#${tag}` })));
    meta.append(wrap);
  }
  paintLoad();
}

function douyinPlaySrc() {
  const id = awemeIdOf(state.url, state.content?.videoId);
  return id ? `/api/v1/videos/play/${id}` : "";
}

function biliPlaySrc() {
  const bvid = bvidOf(state.url, state.content?.videoId);
  if (!bvid) return "";
  return `/api/v1/videos/bili-play/${encodeURIComponent(bvid)}?p=${pageFrom(state.url)}`;
}

function directPlaySrc() {
  if (isDouyin()) return douyinPlaySrc();
  const src = biliPlaySrc();
  const frame = $("player-frame");
  if (src && frame?.dataset.fallback === src) return "";
  return src;
}

function showEmbed(time, forceTime) {
  const frame = $("player-frame");
  const video = $("player-video");
  const fallback = $("player-fallback");
  if (video) {
    video.hidden = true;
    video.pause();
  }
  if (!frame) return;
  const base = playerSrc(state.url, 0);
  if (!base) {
    frame.hidden = true;
    if (fallback) {
      fallback.hidden = !state.content?.cover;
      fallback.src = state.content?.cover || "";
    }
    return;
  }
  const sameVideo = frame.dataset.base === base;
  if (!sameVideo || forceTime) {
    const next = playerSrc(state.url, forceTime ? time : 0);
    frame.dataset.base = base;
    if (frame.dataset.timeSrc !== next) {
      frame.dataset.timeSrc = next;
      frame.src = next;
    }
  }
  frame.hidden = false;
  if (fallback) fallback.hidden = true;
}

function paintPlayer() {
  const frame = $("player-frame");
  const video = $("player-video");
  const fallback = $("player-fallback");
  const playUrl = directPlaySrc();
  if (playUrl && video) {
    if (frame) {
      frame.hidden = true;
      frame.removeAttribute("src");
      delete frame.dataset.base;
      delete frame.dataset.timeSrc;
    }
    video.hidden = false;
    if (video.dataset.src !== playUrl) {
      video.dataset.src = playUrl;
      video.src = playUrl;
      if (state.content?.cover) video.poster = state.content.cover;
    }
    if (fallback) fallback.hidden = true;
    return;
  }
  if (video) {
    video.hidden = true;
    video.pause();
    if (video.dataset.src) {
      video.removeAttribute("src");
      video.dataset.src = "";
    }
  }
  showEmbed(0, false);
}

function paintChat() {
  const log = $("chat-log");
  if (!log) return;
  const near = log.scrollHeight - log.scrollTop - log.clientHeight < 90;
  log.replaceChildren();
  if (!state.messages.length) {
    log.append(h("p", { class: "hint", text: "回答只依据这条视频的字幕。引用原话时会带上可以点击的时间。" }));
  }
  for (const message of state.messages) {
    const bubble = h("div", { class: `bubble ${message.role === "user" ? "user" : "assistant"}` });
    textWithTimes(message.content || (state.chatBusy && message.role === "assistant" ? "…" : ""), bubble);
    log.append(bubble);
  }
  if (near) log.scrollTop = log.scrollHeight;
}

let chatFrame = 0;
let chatToken = 0;
function scheduleChatPaint(token) {
  chatToken = token;
  if (chatFrame) return;
  chatFrame = requestAnimationFrame(() => {
    chatFrame = 0;
    if (chatToken !== state.token) return;
    const log = $("chat-log");
    const last = state.messages[state.messages.length - 1];
    const bubble = log?.querySelector(".bubble.assistant:last-child");
    if (!log || !last || last.role !== "assistant" || !bubble) {
      paintChat();
      return;
    }
    const near = log.scrollHeight - log.scrollTop - log.clientHeight < 90;
    bubble.replaceChildren();
    textWithTimes(last.content || (state.chatBusy ? "…" : ""), bubble);
    if (near) log.scrollTop = log.scrollHeight;
  });
}

function paintSuggest() {
  const box = $("suggest");
  if (!box) return;
  const questions = questionsFrom(displaySummary());
  const list = questions.length
    ? questions
    : (state.summary ? ["这个视频主要讲了什么？", "有哪些值得记住的结论？", "请按时间顺序概括一下"] : []);
  box.replaceChildren(...list.map((question) => h("button", {
    type: "button",
    class: "chip",
    "data-act": "ask",
    "data-q": question,
    text: question,
  })));
}

const TABS = [
  ["summary", "全文总结"],
  ["chapters", "章节"],
  ["translate", "原文翻译"],
  ["highlights", "高光笔记"],
  ["script", "字幕脚本"],
  ["frames", "画面分析"],
];

function paintTabs() {
  const bar = $("tabs");
  if (!bar) return;
  let indicator = bar.querySelector(".tab-indicator");
  const animate = !!(indicator && indicator.style.width);
  if (!indicator) indicator = h("span", { class: "tab-indicator", "aria-hidden": "true" });
  bar.replaceChildren(indicator, ...TABS.map(([id, label]) => {
    const count = id === "highlights" ? ` (${state.highlights?.highlights?.length || 0})` : "";
    return h("button", {
      type: "button",
      class: `tab${state.tab === id ? " on" : ""}`,
      "data-act": "tab",
      "data-tab": id,
      text: label + count,
    });
  }));
  moveTabIndicator(animate);
}

function moveTabIndicator(animate) {
  const bar = $("tabs");
  const indicator = bar?.querySelector(".tab-indicator");
  const active = bar?.querySelector(".tab.on");
  if (!indicator || !active) return;
  placeIndicator(active, animate);
}

function placeIndicator(tab, animate) {
  const bar = $("tabs");
  const indicator = bar?.querySelector(".tab-indicator");
  if (!indicator || !tab) return;
  if (!animate) indicator.style.transition = "none";
  indicator.style.width = `${tab.offsetWidth}px`;
  indicator.style.height = `${tab.offsetHeight}px`;
  indicator.style.transform = `translate(${tab.offsetLeft}px, ${tab.offsetTop}px)`;
  if (!animate) {
    indicator.getBoundingClientRect();
    indicator.style.transition = "";
  }
}

function bindScrollShadow(el) {
  if (!el || el.dataset.shadow) return;
  el.dataset.shadow = "1";
  const update = () => el.classList.toggle("is-scrolled", el.scrollTop > 2);
  el.addEventListener("scroll", update, { passive: true });
  update();
}

function spawnRipple(event) {
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const button = event.target.closest("button");
  if (!button || button.disabled) return;
  const rect = button.getBoundingClientRect();
  const size = Math.max(rect.width, rect.height);
  const ripple = document.createElement("span");
  const light = button.matches(".primary, .nav-btn, .send, .tab.on, .tab.hot, .side-label .text-btn");
  ripple.className = light ? "ripple ripple-light" : "ripple";
  ripple.style.width = `${size}px`;
  ripple.style.height = `${size}px`;
  ripple.style.left = `${event.clientX - rect.left - size / 2}px`;
  ripple.style.top = `${event.clientY - rect.top - size / 2}px`;
  button.appendChild(ripple);
  ripple.addEventListener("animationend", () => ripple.remove());
}

function tool(act, label, extra) {
  return h("button", { type: "button", class: "tool", "data-act": act, ...extra, text: label });
}

function paintTools() {
  const host = $("tools");
  if (!host) return;
  host.replaceChildren(h("div", { class: "tools" },
    h("span", {
      id: "status-pill",
      class: `pill ${state.statusKind || (state.summary ? "ok" : "")}`,
      text: state.statusText || (state.summary ? "总结完成" : "待总结"),
    }),
    h("div", { class: "tool-group" },
      tool("add-collection", "添加合集", { "data-pop": "collection" }),
      tool("copy", "复制"),
      tool("doc-more", "更多", { "data-pop": "doc-more" }))));
}

function paintDoc() {
  const body = $("doc-body");
  if (!body) return;
  const top = body.scrollTop;
  body.replaceChildren();
  if (state.error && !state.summary && state.tab === "summary") {
    body.append(h("div", { class: "err", text: state.error }));
  }
  const renderers = {
    summary: renderSummary,
    chapters: renderChapters,
    translate: renderTranslate,
    highlights: renderHighlights,
    script: renderScript,
    frames: renderFrames,
  };
  (renderers[state.tab] || renderSummary)(body);
  body.scrollTop = top;
}

function renderSummary(body) {
  if (state.editing) {
    const area = h("textarea", { class: "editor", id: "summary-editor" });
    area.value = displaySummary();
    body.append(area, h("div", { class: "row-actions" },
      h("button", { class: "primary", type: "button", "data-act": "save-summary", text: "保存" }),
      h("button", { class: "tool", type: "button", "data-act": "cancel-summary", text: "取消" })));
    return;
  }
  const text = displaySummary();
  if (state.summaryEdit != null) {
    body.append(h("div", { class: "row-actions" },
      h("button", { class: "tool", type: "button", "data-act": "reset-summary", text: "恢复生成稿" })));
  }
  if (!text) {
    body.append(h("div", { class: "empty" },
      h("b", { text: state.busy.summary ? "正在生成总结" : "还没有总结" }),
      state.busy.summary ? "字幕到手后会自动写摘要和亮点。" : "可以重新总结。"));
    return;
  }
  const root = h("div", { id: "summary-md" });
  body.append(root);
  syncMarkdown(root, text);
}

function renderChapters(body) {
  const head = h("div", { class: "panel-head" });
  const seg = h("div", { class: "seg" });
  for (const [id, label] of [["timeline", "时间线"], ["thematic", "主题"]]) {
    seg.append(h("button", {
      type: "button",
      class: state.chapterMode === id ? "on" : "",
      "data-act": "chapter-mode",
      "data-mode": id,
      text: label,
    }));
  }
  head.append(seg, h("button", {
    class: "primary",
    type: "button",
    "data-act": "make-chapters",
    disabled: state.busy.chapters ? "disabled" : null,
    text: state.busy.chapters ? "生成中" : (state.chapterDetail ? "重新生成" : "生成章节摘要"),
  }));
  body.append(head);
  if (state.chapterMode === "thematic") {
    const input = h("input", { class: "search", id: "focus-topics", placeholder: "聚焦主题，用逗号分隔", value: state.focus });
    input.addEventListener("change", () => { state.focus = input.value; });
    body.append(input);
  }
  if (state.progress && state.busy.chapters) body.append(h("p", { class: "muted", text: state.progress }));
  const chapters = outlineChapters();
  if (!chapters.length) {
    body.append(h("div", { class: "empty" }, h("b", { text: "暂无章节" }), "可以按时间线或主题重新划分。"));
    return;
  }
  if (chapters.some((item) => item.rough)) {
    body.append(h("p", { class: "muted", text: "下面是按时间均分的快速定位，生成后会换成真正的章节摘要。" }));
  }
  if (state.chapterDetail?.summary) {
    const overview = h("p");
    textWithTimes(state.chapterDetail.summary, overview);
    body.append(overview);
  }
  for (const chapter of chapters) {
    const button = h("div", { class: "chapter", "data-act": "seek", "data-t": chapter.start || 0 });
    button.append(
      h("time", { text: fmt(chapter.start) }),
      h("b", { text: chapter.title || "未命名章节" }),
    );
    if (chapter.summary) {
      const p = h("p");
      textWithTimes(chapter.summary, p);
      button.append(p);
    }
    body.append(button);
  }
}

function renderTranslate(body) {
  const head = h("div", { class: "panel-head" });
  const select = h("select", { id: "lang", class: "search" });
  for (const [id, label] of [["en", "英文"], ["ja", "日文"], ["ko", "韩文"], ["zh-TW", "繁体中文"], ["fr", "法文"], ["de", "德文"], ["es", "西班牙文"]]) {
    const option = h("option", { value: id, text: label });
    if (id === state.lang) option.selected = true;
    select.append(option);
  }
  select.addEventListener("change", () => {
    state.lang = select.value;
    state.sentences.forEach((line) => { line.translation = ""; });
    ensureTranslate(true);
  });
  head.append(
    h("span", { class: "muted", text: state.progress || `${state.sentences.length} 句` }),
    select,
    h("button", {
      type: "button",
      class: `tool${state.onlyTrans ? " on" : ""}`,
      "data-act": "toggle-trans",
      text: "仅译文",
    }));
  body.append(head);
  if (state.busy.translate) {
    const done = state.sentences.filter((line) => line.translation).length;
    const pct = state.sentences.length ? Math.round((done / state.sentences.length) * 100) : 4;
    body.append(h("div", { class: "progress" }, h("span", { style: `width:${pct}%` })));
  }
  renderLines(body, state.onlyTrans ? "translation" : "bilingual");
}

function renderHighlights(body) {
  const list = state.highlights?.highlights || [];
  if (!list.length) {
    body.append(h("div", { class: "empty" },
      h("b", { text: state.busy.highlights ? "正在挑选高光" : "还没有高光笔记" }),
      "从字幕里找出值得回看的原句，并说明为什么值得看。",
      h("div", { class: "row-actions" }, h("button", {
        class: "primary",
        type: "button",
        "data-act": "make-highlights",
        disabled: state.busy.highlights ? "disabled" : null,
        text: state.busy.highlights ? "生成中" : "生成高光笔记",
      }))));
    return;
  }
  if (state.highlights.title) body.append(h("h3", { text: state.highlights.title }));
  body.append(h("div", { class: "panel-head" }, h("span", { class: "muted", text: `${list.length} 条` }),
    h("button", { class: "tool", type: "button", "data-act": "make-highlights", "data-refresh": "1", text: "重新生成" })));
  for (const item of list) {
    const card = h("button", { type: "button", class: "hl", "data-act": "seek", "data-t": item.start || 0 });
    card.append(h("time", { text: `${fmt(item.start)} – ${fmt(item.end)}` }), h("b", { text: item.title || "高光" }));
    if (item.quote) card.append(h("p", { text: item.quote }));
    if (item.comment) card.append(h("p", { class: "trans", text: item.comment }));
    body.append(card);
  }
}

function renderScript(body) {
  const head = h("div", { class: "panel-head" });
  const search = h("input", { class: "search", id: "line-search", placeholder: "搜索字幕", value: state.scriptQuery || "" });
  const seg = h("div", { class: "seg" });
  seg.append(
    h("button", { type: "button", class: state.scriptMode === "raw" ? "on" : "", "data-act": "script-mode", "data-mode": "raw", text: "逐字稿" }),
    h("button", { type: "button", class: state.scriptMode === "polish" ? "on" : "", "data-act": "script-mode", "data-mode": "polish", text: "润色" }),
  );
  head.append(
    h("span", { class: "muted", text: `共 ${state.sentences.length} 句` }),
    search,
    seg,
    h("button", { type: "button", class: `tool${state.onlyTrans ? " on" : ""}`, "data-act": "script-bilingual", text: "双语" }),
    h("button", { type: "button", class: "tool", "data-act": "proofread", text: state.busy.proofread ? "校对中" : "校对" }),
    h("button", { type: "button", class: `tool${state.scriptEdit ? " on" : ""}`, "data-act": "toggle-script-edit", text: state.scriptEdit ? "完成" : "编辑" }),
  );
  body.append(head);
  if (state.scriptMode === "polish") {
    if (!state.polish) {
      body.append(h("div", { class: "empty" },
        h("b", { text: state.busy.polish ? "正在润色" : "还没有润色稿" }),
        "把口播合并成段落后再整理可读性。"));
      return;
    }
    for (const paragraph of state.polish.paragraphs || []) {
      const card = h("button", { type: "button", class: "chapter", "data-act": "seek", "data-t": paragraph.start || 0 });
      card.append(h("time", { text: fmt(paragraph.start) }), h("p", { text: paragraph.polished || paragraph.text || "" }));
      if (paragraph.polished && paragraph.text) card.append(h("p", { class: "trans", text: paragraph.text }));
      body.append(card);
    }
    return;
  }
  renderLines(body, state.onlyTrans ? "bilingual" : "script");
}

function renderLines(body, mode) {
  const query = (state.scriptQuery || "").trim();
  state.sentences.forEach((line, index) => {
    if (query && !`${line.text} ${line.translation || ""}`.includes(query)) return;
    const row = h("div", { class: `line${Math.abs(line.start - state.time) < 0.2 ? " active" : ""}`, "data-i": index });
    const jump = h("button", { type: "button", class: "ts", "data-act": "seek", "data-t": line.start, text: fmt(line.start) });
    const main = h("div");
    if (state.scriptEdit && state.tab === "script") {
      const input = h("textarea", { class: "editor", rows: "2" });
      input.value = line.text;
      input.addEventListener("change", () => saveLineEdit(index, input.value));
      main.append(input);
    } else if (mode === "translation" && line.translation) {
      main.append(h("p", { text: line.translation }));
    } else {
      main.append(h("p", { text: line.text }));
      if (mode !== "script" && line.translation) main.append(h("p", { class: "trans", text: line.translation }));
    }
    row.append(jump, main);
    row.addEventListener("click", (event) => {
      if (event.target.closest("textarea, button")) return;
      seek(line.start);
    });
    body.append(row);
  });
}

function renderFrames(body) {
  if (!state.shots.length) {
    body.append(h("div", { class: "empty" },
      h("b", { text: state.busy.frames ? "正在抓取画面" : "还没有画面" }),
      "按章节或均匀时间点截取画面，点击可以跳转播放。",
      h("div", { class: "row-actions" }, h("button", {
        class: "primary",
        type: "button",
        "data-act": "make-frames",
        disabled: state.busy.frames ? "disabled" : null,
        text: state.busy.frames ? "抓取中" : "抓取画面",
      }))));
    if (state.progress) body.append(h("p", { class: "muted", text: state.progress }));
    return;
  }
  body.append(h("div", { class: "panel-head" },
    h("span", { class: "muted", text: `${state.shots.filter((shot) => shot.success).length} 张` }),
    h("button", { class: "tool", type: "button", "data-act": "make-frames", "data-refresh": "1", text: "重新抓取" })));
  const grid = h("div", { class: "shots" });
  for (const shot of state.shots) {
    const card = h("button", { type: "button", class: "shot", "data-act": "shot", "data-t": shot.timestamp || 0, "data-url": shot.url || "" });
    if (shot.success && shot.url) card.append(h("img", { src: shot.url, alt: fmt(shot.timestamp) }));
    else card.append(h("div", { class: "empty", text: shot.error || "这一帧没有抓到" }));
    const caption = outlineChapters().find((chapter) => Math.abs((chapter.start || 0) - (shot.timestamp || 0)) < 2);
    card.append(h("div", null, h("time", { text: fmt(shot.timestamp) }), caption ? ` ${caption.title}` : ""));
    grid.append(card);
  }
  body.append(grid);
}

let seekGen = 0;
function seek(time) {
  state.time = Math.max(0, Number(time) || 0);
  const video = $("player-video");
  if (video && !video.hidden && video.dataset.src) {
    const gen = ++seekGen;
    const jump = () => {
      if (gen !== seekGen || video.hidden) return;
      try {
        video.currentTime = state.time;
      } catch {
        /* 元数据还没到时，等 loadedmetadata 再跳 */
      }
    };
    if (video.readyState >= 1) jump();
    else video.addEventListener("loadedmetadata", jump, { once: true });
    const play = video.play();
    if (play && typeof play.catch === "function") play.catch(() => {});
  } else {
    showEmbed(state.time, true);
  }
  document.querySelectorAll(".line.active").forEach((node) => node.classList.remove("active"));
  const index = state.sentences.findIndex((line, i) => {
    const next = state.sentences[i + 1]?.start ?? Infinity;
    return state.time >= line.start && state.time < next;
  });
  const row = index >= 0 ? document.querySelector(`.line[data-i="${index}"]`) : null;
  if (row) {
    row.classList.add("active");
    row.scrollIntoView({ block: "nearest" });
  }
}

function enterVideo() {
  const reveal = () => {
    mountVideo();
    paintSide();
  };
  const home = document.querySelector("#main");
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (!home?.querySelector(".home") || reduce) {
    reveal();
    return;
  }
  let done = false;
  const go = () => {
    if (done) return;
    done = true;
    reveal();
  };
  home.classList.add("view-leave");
  home.addEventListener("animationend", go, { once: true });
  window.setTimeout(go, 600);
}

async function openUrl(raw, options = {}) {
  const url = normalizeInput(raw);
  if (!url) {
    toast("请输入视频链接");
    return;
  }
  const refresh = !!(options.refresh || state.ignoreCache);
  if (normalizeInput(state.url) !== url) captureVisible();
  const saved = sessions.get(url);
  if (!refresh && reusable(saved)) {
    showSession(saved, options);
    if (!saved.series) loadSeries(saved.url, saved.token);
    return;
  }
  const session = sessionOf(url);
  jobs[`${session.url}|summary`]?.abort();
  jobs[`${url}|summary`]?.abort();
  jobs[`${url}|transcript`]?.abort();
  const token = ++session.token;
  session.content = null;
  session.sentences = [];
  session.summary = "";
  session.chapters = [];
  session.chapterDetail = null;
  session.highlights = null;
  session.shots = [];
  session.polish = null;
  session.messages = [];
  session.series = null;
  session.error = "";
  session.busy = { transcript: true };
  session.statusText = "正在解析视频…";
  session.statusKind = "run";
  session.pct = null;
  session.tab = "summary";
  showSession(session, options);
  loadSeries(url, token);
  try {
    await sse("/api/v1/videos/transcript", withAi({ url, refresh }), (event, data) => {
      if (token !== session.token) return;
      if (event === "meta") {
        session.content = data.content || {};
        if (Array.isArray(session.content.chapters)) session.chapters = session.content.chapters;
        if (session.content.url) {
          session.url = session.content.url;
          rememberSession(session, session.url);
        }
        remember(session.content);
        if (showing(session)) {
          state.content = session.content;
          state.chapters = session.chapters;
          state.url = session.url;
          paintMeta();
          paintPlayer();
          setUrlParam(session.url);
        }
      } else if (event === "stage" || event === "progress") {
        const known = Number(data.pct);
        session.statusText = data.message || "正在处理…";
        session.statusKind = "run";
        session.pct = Number.isFinite(known) ? known : (data.stage === "asr" ? 32 : 14);
        if (showing(session)) setStatus(session.statusText, "run", session.pct);
      } else if (event === "transcript") {
        session.sentences = (data.lines || []).map((line) => ({
          start: Number(line.start) || 0,
          end: Number(line.end) || 0,
          text: line.text || "",
          source: line.text || "",
          translation: "",
        }));
        if (showing(session)) {
          state.sentences = session.sentences;
          applyLineEdits();
          session.sentences = state.sentences;
          paintMeta();
          if (state.tab === "script" || state.tab === "translate") paintDoc();
        }
      }
    }, jobFor(url, "transcript"));
  } catch (error) {
    if (error.name === "AbortError" || token !== session.token) return;
    session.error = error.message;
    session.statusText = "解析失败";
    session.statusKind = "err";
    session.busy.transcript = false;
    if (showing(session)) {
      state.error = session.error;
      setStatus(session.statusText, "err");
      paintDoc();
    }
    return;
  }
  session.busy.transcript = false;
  if (token !== session.token) return;
  if (!session.sentences.length) {
    session.error = "没有获取到字幕内容";
    session.statusText = session.error;
    session.statusKind = "err";
    if (showing(session)) {
      state.error = session.error;
      setStatus(session.statusText, "err");
      paintDoc();
    }
    return;
  }
  session.statusText = "转写完成";
  session.statusKind = "ok";
  session.pct = null;
  if (showing(session)) setStatus(session.statusText, "ok");
  await runSummary(refresh, token, session);
}

async function runSummary(refresh, token = state.token, session = sessionOf(state.url)) {
  if (!session?.url) return;
  const gen = (session.summaryGen || 0) + 1;
  session.summaryGen = gen;
  session.busy.summary = true;
  session.summary = "";
  session.statusText = "正在生成总结…";
  session.statusKind = "run";
  session.pct = 96;
  if (showing(session)) {
    state.busy = session.busy;
    state.summary = "";
    setStatus(session.statusText, "run", 96);
    paintDoc();
  }
  try {
    await sse("/api/v1/videos/analyze", withAi({ url: session.url, refresh: !!refresh }), (event, data) => {
      if (token !== session.token) return;
      if (event === "meta" && data.content) {
        session.content = { ...session.content, ...data.content };
        if (showing(session)) {
          state.content = session.content;
          paintMeta();
        }
      } else if (event === "delta") {
        session.summary += data.text || "";
        if (showing(session)) {
          state.summary = session.summary;
          if (state.tab === "summary" && !state.editing) scheduleSummaryPaint(token);
        }
      } else if (event === "summary") {
        session.summary = data.text || session.summary;
        if (showing(session)) {
          state.summary = session.summary;
          if (state.tab === "summary" && !state.editing) scheduleSummaryPaint(token);
          paintMeta();
          paintSuggest();
        }
      } else if (event === "chapters") {
        session.chapters = Array.isArray(data.chapters) ? data.chapters : [];
        if (showing(session) && state.tab === "chapters") {
          state.chapters = session.chapters;
          paintDoc();
        }
      } else if (event === "stage") {
        session.statusText = data.message || "正在生成总结…";
        session.statusKind = "run";
        if (showing(session)) setStatus(session.statusText, "run", 96);
      }
    }, jobFor(session.url, "summary"));
    if (token !== session.token) return;
    session.statusText = "总结完成";
    session.statusKind = "ok";
    session.pct = null;
    if (showing(session)) {
      setStatus(session.statusText, "ok");
      paintSuggest();
    }
  } catch (error) {
    if (error.name === "AbortError" || token !== session.token) return;
    session.error = error.message;
    session.statusText = "总结失败";
    session.statusKind = "err";
    if (showing(session)) {
      state.error = session.error;
      setStatus(session.statusText, "err");
      if (state.tab === "summary") paintDoc();
    }
  } finally {
    if (session.summaryGen === gen) {
      session.busy.summary = false;
      if (showing(session)) state.busy = session.busy;
    }
  }
}

function chatHistory(list) {
  const copy = list.slice();
  const last = copy[copy.length - 1];
  if (last && last.role === "assistant" && !last.content) copy.pop();
  return copy.filter((item) => item.content);
}

function saveChat() {
  chats[state.url] = state.messages.filter((item) => item.content);
}

async function sendChat(raw) {
  const text = String(raw || "").trim();
  if (!text || state.chatBusy || !state.url) return;
  const input = $("chat-input");
  if (input) input.value = "";
  state.messages.push({ role: "user", content: text });
  state.messages.push({ role: "assistant", content: "" });
  state.chatBusy = true;
  paintChat();
  const token = state.token;
  try {
    await sse("/api/v1/videos/chat", withAi({
      url: state.url,
      messages: chatHistory(state.messages),
    }), (event, data) => {
      if (token !== state.token || event !== "delta") return;
      state.messages[state.messages.length - 1].content += data.text || "";
      scheduleChatPaint(token);
    }, job("chat"));
    saveChat();
  } catch (error) {
    if (error.name === "AbortError") return;
    state.messages[state.messages.length - 1].content = error.message;
    paintChat();
  } finally {
    state.chatBusy = false;
    paintChat();
  }
}

async function ensureTranslate(refresh) {
  if (!state.url || state.busy.translate) return;
  if (!refresh && state.sentences.some((line) => line.translation)) {
    paintDoc();
    return;
  }
  state.busy.translate = true;
  state.progress = "正在翻译…";
  paintDoc();
  const token = state.token;
  const lang = state.lang;
  try {
    await sse("/api/v1/videos/translate", withAi({ url: state.url, lang, refresh: !!refresh }), (event, data) => {
      if (token !== state.token || state.lang !== lang) return;
      if (event === "progress") state.progress = `翻译 ${data.done || 0}/${data.total || state.sentences.length}`;
      if (event === "translated" && Array.isArray(data.lines)) {
        const offset = Number(data.start) || 0;
        data.lines.forEach((line, index) => {
          const slot = state.sentences[offset + index];
          if (slot && line.translation) slot.translation = line.translation;
        });
      }
      if (state.tab === "translate" || (state.tab === "script" && state.onlyTrans)) paintDoc();
    }, job("translate"));
    state.progress = "";
  } catch (error) {
    if (error.name !== "AbortError") {
      state.progress = "";
      toast(error.message);
    }
  } finally {
    state.busy.translate = false;
    if (state.tab === "translate") paintDoc();
  }
}

async function ensureHighlights(refresh) {
  if (!state.url || state.busy.highlights) return;
  if (!refresh && state.highlights) return;
  state.busy.highlights = true;
  paintDoc();
  paintTabs();
  const token = state.token;
  try {
    await sse("/api/v1/videos/highlights", withAi({ url: state.url, language: "zh-CN", refresh: !!refresh }), (event, data) => {
      if (token !== state.token) return;
      if (event === "result") state.highlights = data;
      if (event === "stage") state.progress = data.message || "";
    }, job("highlights"));
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  } finally {
    state.busy.highlights = false;
    state.progress = "";
    paintTabs();
    if (state.tab === "highlights") paintDoc();
  }
}

async function ensureChapters(refresh) {
  if (!state.url || state.busy.chapters) return;
  state.busy.chapters = true;
  state.progress = "正在生成章节…";
  paintDoc();
  const token = state.token;
  try {
    await sse("/api/v1/videos/chapters", withAi({
      url: state.url,
      refresh: !!refresh,
      mode: state.chapterMode,
      language: "zh-CN",
      focusTopics: state.focus,
    }), (event, data) => {
      if (token !== state.token) return;
      if (event === "stage") state.progress = data.message || "";
      if (event === "result") {
        state.chapterDetail = data;
        if (Array.isArray(data.chapters)) state.chapters = data.chapters;
      }
      if (state.tab === "chapters") paintDoc();
    }, job("chapters"));
    state.progress = "";
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
    state.progress = "";
  } finally {
    state.busy.chapters = false;
    if (state.tab === "chapters") paintDoc();
  }
}

async function ensurePolish(refresh) {
  if (!state.url || state.busy.polish) return;
  if (!refresh && state.polish) {
    paintDoc();
    return;
  }
  state.busy.polish = true;
  paintDoc();
  const token = state.token;
  try {
    await sse("/api/v1/videos/polish", withAi({ url: state.url, refresh: !!refresh }), (event, data) => {
      if (token !== state.token) return;
      if (event === "result") state.polish = data;
    }, job("polish"));
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  } finally {
    state.busy.polish = false;
    if (state.tab === "script") paintDoc();
  }
}

async function runProofread() {
  if (!state.url || state.busy.proofread) return;
  state.busy.proofread = true;
  paintDoc();
  const token = state.token;
  try {
    await sse("/api/v1/videos/proofread", withAi({ url: state.url, refresh: false }), (event, data) => {
      if (token !== state.token || event !== "result" || !Array.isArray(data.lines)) return;
      data.lines.forEach((line, index) => {
        if (state.sentences[index] && line.text) {
          state.sentences[index].text = line.text;
          saveLineEdit(index, line.text);
        }
      });
    }, job("proofread"));
    toast("校对已写回字幕");
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  } finally {
    state.busy.proofread = false;
    if (state.tab === "script") paintDoc();
  }
}

async function ensureFrames(refresh) {
  if (!state.url || state.busy.frames) return;
  const timestamps = sampleTimes();
  if (!timestamps.length) {
    toast("还没有可用的时间点");
    return;
  }
  if (!refresh && state.shots.length) return;
  state.busy.frames = true;
  state.progress = "正在抓取画面…";
  state.shots = [];
  paintDoc();
  const token = state.token;
  try {
    await sse("/api/v1/videos/screenshots", {
      url: state.url,
      timestamps,
      refresh: !!refresh,
    }, (event, data) => {
      if (token !== state.token) return;
      if (event === "stage") state.progress = data.message || "";
      if (event === "result") state.shots = data.screenshots || [];
      if (state.tab === "frames") paintDoc();
    }, job("frames"));
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  } finally {
    state.busy.frames = false;
    state.progress = "";
    if (state.tab === "frames") paintDoc();
  }
}

function currentPlainText() {
  if (state.tab === "translate" || (state.tab === "script" && state.onlyTrans)) {
    return state.sentences.map((line) => `${fmt(line.start)} ${line.text}${line.translation ? `\n${line.translation}` : ""}`).join("\n\n");
  }
  if (state.tab === "script") {
    if (state.scriptMode === "polish" && state.polish) {
      return (state.polish.paragraphs || []).map((item) => `${fmt(item.start)} ${item.polished || item.text}`).join("\n\n");
    }
    return state.sentences.map((line) => `${fmt(line.start)} ${line.text}`).join("\n");
  }
  if (state.tab === "highlights") {
    return (state.highlights?.highlights || []).map((item) => `${fmt(item.start)} ${item.title}\n${item.quote}\n${item.comment}`).join("\n\n");
  }
  if (state.tab === "chapters") {
    return outlineChapters().map((item) => `${fmt(item.start)} ${item.title}\n${item.summary || ""}`).join("\n\n");
  }
  return displaySummary();
}

function exportMarkdown() {
  const content = state.content || {};
  const lines = [`# ${content.title || "视频"}`, "", `> ${content.author || ""} · ${fmt(durationOf())} · ${content.videoId || ""}`, ""];
  if (displaySummary()) lines.push(displaySummary(), "");
  const chapters = outlineChapters().filter((item) => !item.rough);
  if (chapters.length) {
    lines.push("## 章节", "");
    chapters.forEach((item) => lines.push(`- \`${fmt(item.start)}\` ${item.title}${item.summary ? `：${item.summary}` : ""}`));
    lines.push("");
  }
  lines.push("## 逐句转写", "");
  state.sentences.forEach((line) => {
    lines.push(`**${fmt(line.start)}** ${line.text}`);
    if (line.translation) lines.push(line.translation);
    lines.push("");
  });
  return lines.join("\n");
}

function exportSrt(bilingual) {
  return state.sentences.map((line, index) => {
    const text = bilingual && line.translation ? `${line.text}\n${line.translation}` : line.text;
    return `${index + 1}\n${srtStamp(line.start)} --> ${srtStamp(line.end || line.start + 1)}\n${text}\n`;
  }).join("\n");
}

function downloadText(filename, text, type) {
  const link = h("a", { href: URL.createObjectURL(new Blob([text], { type })), download: filename });
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

function progressToast(text) {
  const box = $("toast");
  const label = h("span");
  const bar = h("span");
  const track = h("div", { class: "progress indet" }, bar);
  box.replaceChildren(h("div", { class: "toast-progress" }, label, track));
  box.hidden = false;
  clearTimeout(toast.timer);
  let closed = false;
  let current = text || "正在处理…";
  const paint = (pct) => {
    if (pct == null || !Number.isFinite(Number(pct))) {
      track.className = "progress indet";
      bar.style.width = "";
      label.textContent = current;
      return;
    }
    const value = Math.max(0, Math.min(100, Number(pct)));
    track.className = "progress";
    bar.style.width = `${value}%`;
    label.textContent = `${current} ${Math.round(value)}%`;
  };
  paint(null);
  return {
    update(message, pct) {
      if (closed) return;
      if (message) current = message;
      paint(pct);
    },
    close() {
      if (closed) return;
      closed = true;
      if (box.contains(track)) box.hidden = true;
    },
  };
}

function mediaFilename(title, kind) {
  const ext = kind === "audio" ? ".m4a" : ".mp4";
  let name = String(title || "").replace(/[\\/:*?"<>|\u0000-\u001f]/g, "_").trim().replace(/^\.+|\.+$/g, "");
  name = name.replace(/\.(mp4|m4a|zip)$/i, "").trim();
  if (!name || name === "..") return kind === "audio" ? "audio.m4a" : "video.mp4";
  return `${Array.from(name).slice(0, 80).join("")}${ext}`;
}

function titleForUrl(url) {
  const episode = (state.picker?.series?.episodes || []).find((item) => item.url === url);
  if (episode?.title) return episode.title;
  if (state.url === url && state.content?.title) return state.content.title;
  const item = loadHistory().find((row) => row.url === url);
  if (item?.title && item.title !== url) return item.title;
  return "";
}

function titlesFor(urls) {
  const map = {};
  for (const url of urls) {
    const title = titleForUrl(url);
    if (title) map[url] = title;
  }
  return map;
}

// 通过 SSE 拿下载进度，完成后用同源地址触发浏览器保存。
async function fetchDownload(url, kind, signal, onProgress, title) {
  let file = null;
  await sse("/api/v1/videos/download", {
    url,
    kind,
    refresh: !!state.ignoreCache,
    title: title || titleForUrl(url),
  }, (event, data) => {
    if (event === "progress") onProgress?.(data.message || data.detail || "正在准备…", data.pct);
    else if (event === "result") file = data;
  }, signal);
  if (!file?.url) throw new Error("下载完成但没有生成文件");
  return file;
}

function saveDownloadedFile(file, kind, title) {
  const named = mediaFilename(title || file.title || "", kind);
  const fallback = kind === "audio" ? "audio.m4a" : "video.mp4";
  const generic = named === fallback || named === "video.mp4" || named === "audio.m4a";
  triggerBrowserDownload(file.url, generic ? (file.filename || fallback) : named);
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("已复制");
  } catch {
    toast("复制失败，请检查浏览器权限");
  }
}

async function downloadMedia(kind) {
  if (!state.url) {
    toast("请先打开一个视频");
    return;
  }
  const label = kind === "audio" ? "音频" : "视频";
  const douyin = isDouyin();
  const title = state.content?.title || "";
  const ui = progressToast(douyin ? "正在抓取抖音原片…" : `正在准备${label}…`);
  try {
    const file = await fetchDownload(state.url, kind, job("download-media"), (message, pct) => {
      ui.update(message || `正在准备${label}…`, pct);
    }, title);
    saveDownloadedFile(file, kind, title);
    toast(`${label}已开始保存，请留意浏览器下载`);
    if (kind === "video" && douyin) refreshLocalPlayer();
  } catch (error) {
    if (error.name === "AbortError") toast("已取消下载");
    else toast(error.message || `${label}下载失败`);
  } finally {
    ui.close();
  }
}

async function refreshLocalPlayer() {
  try {
    let file = null;
    await sse("/api/v1/videos/download", { url: state.url, kind: "video", refresh: false }, (event, data) => {
      if (event === "result") file = data;
    }, job("download-player"));
    const video = $("player-video");
    if (!file?.url || !video) return;
    const src = `${file.url}${file.url.includes("?") ? "&" : "?"}v=${Date.now()}`;
    video.hidden = false;
    video.dataset.src = src;
    video.src = src;
    const frame = $("player-frame");
    if (frame) frame.hidden = true;
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  }
}

async function runArticle() {
  const token = state.token;
  let text = "";
  openModal(h("div", { class: "dialog" },
    h("div", { class: "dialog-head" }, h("h3", { text: "改写文章" }), h("button", { class: "icon-btn", type: "button", "data-act": "close-modal", text: "×" })),
    h("div", { id: "article-body", class: "doc-body" }, h("p", { class: "muted", text: "正在根据字幕撰写…" }))));
  const paint = () => {
    const host = $("article-body");
    if (!host) return;
    host.replaceChildren();
    renderMarkdown(text, host);
  };
  try {
    await sse("/api/v1/videos/article", withAi({ url: state.url, refresh: false }), (event, data) => {
      if (token !== state.token) return;
      if (event === "delta") text += data.text || "";
      if (event === "article") text = typeof data === "string" ? data : (data.text || text);
      paint();
    }, job("article"));
    const host = $("article-body");
    host?.parentElement?.append(h("div", { class: "row-actions" },
      h("button", { class: "primary", type: "button", "data-act": "copy-article", text: "复制" }),
      h("button", { class: "tool", type: "button", "data-act": "save-article", text: "导出 Markdown" })));
    state.article = text;
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  }
}

function openModal(node) {
  const modal = $("modal");
  modal.replaceChildren(node);
  modal.hidden = false;
}

function closeModal() {
  if (state.picker?.running) {
    jobs.batch?.abort();
    state.picker.running = false;
  }
  state.picker = null;
  const modal = $("modal");
  modal.hidden = true;
  modal.replaceChildren();
}

function closePop() {
  document.querySelectorAll(".side-row.menu-open").forEach((el) => el.classList.remove("menu-open"));
  const pop = $("pop");
  pop.hidden = true;
  pop.classList.remove("pop-narrow");
  pop.replaceChildren();
  delete pop.dataset.for;
}

function togglePop(anchor, node, narrow) {
  const pop = $("pop");
  const key = anchor.dataset.pop || "menu";
  if (!pop.hidden && pop.dataset.for === key) {
    closePop();
    return;
  }
  const rect = anchor.getBoundingClientRect();
  pop.dataset.for = key;
  pop.classList.toggle("pop-narrow", !!narrow);
  pop.replaceChildren(node);
  pop.hidden = false;
  const width = narrow ? 176 : 230;
  pop.style.width = `${width}px`;
  pop.style.top = `${rect.bottom + 6}px`;
  pop.style.left = `${Math.max(8, Math.min(rect.right - width, window.innerWidth - width - 8))}px`;
}

function openSettings() {
  const cfg = loadJson(AI_KEY, {});
  const form = h("form", { class: "dialog narrow", id: "settings-form" });
  form.append(
    h("div", { class: "dialog-head" }, h("h3", { text: "模型设置" }), h("button", { class: "icon-btn", type: "button", "data-act": "close-modal", text: "×" })),
    h("p", { class: "muted", text: "留空则使用服务器默认模型。这里只能填公网 https；本机模型写在服务器的 OPENAI_BASE_URL。模型配置会留下来，合集和文稿刷新后清空。" }),
    field("接口地址", "baseUrl", cfg.baseUrl || "", "https://api.openai.com/v1"),
    field("API Key", "apiKey", cfg.apiKey || "", "sk-…", "password"),
    field("模型名", "model", cfg.model || "", state.health?.model || "model"),
    h("label", { class: "checks" }, h("input", { type: "checkbox", name: "ignore", checked: state.ignoreCache ? "checked" : null }), "提取时忽略缓存"),
    h("div", { class: "row-actions" }, h("button", { class: "primary", type: "submit", text: "保存" })),
  );
  if (state.health) {
    const tools = state.health.tools || {};
    form.append(h("p", { class: "muted", text: `服务模型 ${state.health.model || "—"} · ffmpeg ${tools.ffmpeg ? "可用" : "未安装"} · 本地转写 ${state.health.asrModelReady ? "可用" : "未安装"}` }));
  }
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const data = new FormData(form);
    const next = {
      baseUrl: String(data.get("baseUrl") || "").trim(),
      apiKey: String(data.get("apiKey") || "").trim(),
      model: String(data.get("model") || "").trim(),
    };
    if (!next.baseUrl && !next.apiKey && !next.model) localStorage.removeItem(AI_KEY);
    else localStorage.setItem(AI_KEY, JSON.stringify(next));
    state.ignoreCache = data.get("ignore") === "on";
    closeModal();
    paintSide();
    toast("设置已保存");
  });
  openModal(form);
}

function field(label, name, value, placeholder, type) {
  const input = h("input", { name, placeholder, type: type || "text", autocomplete: "off" });
  input.value = value;
  return h("label", { class: "field" }, label, input);
}

function openMind() {
  const summary = displaySummary();
  if (!summary) {
    toast("还没有可以展开的总结");
    return;
  }
  const sections = parseSections(summary);
  const root = h("div", { class: "mind" });
  root.append(h("div", { class: "mind-root", text: state.content?.title || "总结" }));
  if (!state.mindFold) state.mindFold = {};
  sections.forEach((section, index) => {
    const open = state.mindFold[index] !== false;
    const button = h("button", { type: "button", class: "mind-sec", "data-act": "fold", "data-i": index, text: `${open ? "▾" : "▸"} ${section.title}` });
    root.append(button);
    if (!open) return;
    section.items.slice(0, 8).forEach((item) => {
      const leaf = h("div", { class: "mind-leaf" });
      textWithTimes(item, leaf);
      root.append(leaf);
    });
  });
  const dialog = h("div", { class: "dialog" },
    h("div", { class: "dialog-head" }, h("h3", { text: "思维导图" }), h("button", { class: "icon-btn", type: "button", "data-act": "close-modal", text: "×" })),
    root,
    h("div", { class: "row-actions" }, h("button", { class: "tool", type: "button", "data-act": "export-mind", text: "导出 SVG" })));
  openModal(dialog);
}

function mindSvg() {
  const sections = parseSections(displaySummary());
  const title = state.content?.title || "总结";
  const rowH = 36;
  let y = 28;
  const nodes = [{ x: 24, y, text: title.slice(0, 28), depth: 0 }];
  y += rowH;
  for (const section of sections) {
    nodes.push({ x: 220, y, text: section.title.slice(0, 22), depth: 1 });
    const parentY = y;
    y += rowH;
    section.items.slice(0, 6).forEach((item) => {
      nodes.push({ x: 460, y, text: item.replace(/\[[^\]]+\]/g, "").trim().slice(0, 26), depth: 2, parentY });
      y += rowH;
    });
  }
  const height = Math.max(160, y + 20);
  const lines = nodes.filter((node) => node.depth > 0).map((node) => {
    const fromX = node.depth === 1 ? 200 : 430;
    const fromY = node.depth === 1 ? 28 : node.parentY;
    return `<path d="M${fromX} ${fromY + 14} C ${fromX + 30} ${fromY + 14}, ${node.x - 30} ${node.y + 14}, ${node.x} ${node.y + 14}" fill="none" stroke="#e7e6e1" stroke-width="1.4"/>`;
  }).join("");
  const boxes = nodes.map((node) => {
    const w = Math.max(88, node.text.length * 14 + 20);
    return `<rect x="${node.x}" y="${node.y}" rx="8" width="${w}" height="28" fill="${node.depth ? "#ffffff" : "#121212"}" stroke="#e7e6e1"/><text x="${node.x + 10}" y="${node.y + 18}" font-size="13" fill="${node.depth ? "#121212" : "#f8f8f6"}" font-family="sans-serif">${escapeXml(node.text)}</text>`;
  }).join("");
  return `<?xml version="1.0" encoding="UTF-8"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="860" height="${height}" viewBox="0 0 860 ${height}">${lines}${boxes}</svg>`;
}

function escapeXml(text) {
  return String(text).replace(/[&<>"']/g, (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;" }[ch]));
}

async function refreshCollections() {
  try {
    const data = await api("/api/v1/collections");
    state.collections = data.collections || [];
  } catch {
    state.collections = [];
  }
  paintSide();
}

async function openCollection(id) {
  captureVisible();
  state.view = "collection";
  try {
    state.collection = await api(`/api/v1/collections/${encodeURIComponent(id)}`);
  } catch (error) {
    toast(error.message);
    return;
  }
  state.collectionMessages = collectionChats[id] ? collectionChats[id].slice() : [];
  if (state.collectionListOpen == null) state.collectionListOpen = true;
  paintSide();
  paintCollection();
}

function setCollectionList(open) {
  state.collectionListOpen = !!open;
  const panel = $("col-fold");
  if (panel) panel.classList.toggle("open", state.collectionListOpen);
  const mark = $("col-fold-mark");
  if (mark) mark.textContent = state.collectionListOpen ? "收起" : "展开";
}

function paintCollection() {
  const item = state.collection;
  if (!item) return;
  const main = h("main", { id: "main", class: "collection" });
  main.append(
    h("div", { class: "dialog-head" },
      h("h2", { text: item.name || "合集" }),
      h("div", { class: "tool-group" },
        h("button", { class: "tool danger", type: "button", "data-act": "delete-collection", text: "删除合集" }),
        h("button", { class: "primary", type: "button", "data-act": "sum-collection", text: "生成合集总览" }))),
    h("p", { class: "muted", id: "col-progress" }),
  );
  const list = h("div", { class: "item-list" });
  for (const video of item.items || []) {
    const row = h("div", { class: "item" });
    row.append(
      video.cover ? h("img", { src: video.cover, alt: "", referrerpolicy: "no-referrer" }) : h("div"),
      h("button", {
        type: "button",
        "data-act": "open-history",
        "data-url": video.url,
        style: "text-align:left;border:0;background:transparent;padding:0",
      }, h("b", { text: video.title || video.url }), h("div", { class: "muted", text: `${video.author || ""} · ${video.status || "pending"}` })),
      h("button", { type: "button", class: "text-btn", "data-act": "remove-collection-item", "data-url": video.url, text: "移出" }),
    );
    list.append(row);
  }
  if (!(item.items || []).length) list.append(h("div", { class: "empty" }, h("b", { text: "合集还是空的" }), "打开一个视频后，用右上角的「添加合集」放进来。"));
  const open = state.collectionListOpen !== false;
  const head = h("button", {
    type: "button",
    class: "fold-head",
    "data-act": "toggle-col-list",
    "aria-expanded": open ? "true" : "false",
  },
    h("span", { text: `视频列表 · ${(item.items || []).length}` }),
    h("span", { id: "col-fold-mark", class: "fold-mark", text: open ? "收起" : "展开" }));
  const body = h("div", { class: "fold-body" }, h("div", { class: "fold-body-inner" }, list));
  main.append(h("section", {
    id: "col-fold",
    class: open ? "fold open" : "fold",
  }, head, body));
  const summary = h("div", { id: "col-summary" });
  renderMarkdown(item.summary || "", summary);
  main.append(summary);
  const log = h("div", { class: "chat-log", id: "col-log" });
  const form = h("form", { class: "chat-form", id: "col-form" },
    h("textarea", { id: "col-input", rows: "1", placeholder: "基于这个合集提问" }),
    h("button", { class: "send", type: "submit", text: "↑" }));
  main.append(h("section", { class: "chat", style: "min-height:280px;margin-top:16px" }, log, form));
  $("app").querySelector("#main")?.replaceWith(main) || $("app").append(main);
  paintCollectionChat();
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    sendCollectionChat($("col-input").value);
  });
}

function paintCollectionChat() {
  const log = $("col-log");
  if (!log) return;
  log.replaceChildren();
  for (const message of state.collectionMessages) {
    const bubble = h("div", { class: `bubble ${message.role === "user" ? "user" : "assistant"}` });
    textWithTimes(message.content, bubble);
    log.append(bubble);
  }
  log.scrollTop = log.scrollHeight;
}

async function sendCollectionChat(raw) {
  const text = String(raw || "").trim();
  if (!text || !state.collection) return;
  const input = $("col-input");
  if (input) input.value = "";
  state.collectionMessages.push({ role: "user", content: text }, { role: "assistant", content: "" });
  paintCollectionChat();
  try {
    await sse(`/api/v1/collections/${encodeURIComponent(state.collection.id)}/chat`, withAi({
      messages: chatHistory(state.collectionMessages),
    }), (event, data) => {
      if (event !== "delta") return;
      state.collectionMessages[state.collectionMessages.length - 1].content += data.text || "";
      paintCollectionChat();
    }, job("collection-chat"));
    collectionChats[state.collection.id] = state.collectionMessages.slice();
  } catch (error) {
    if (error.name === "AbortError") return;
    state.collectionMessages[state.collectionMessages.length - 1].content = error.message;
    paintCollectionChat();
  }
}

async function summarizeCollection() {
  const progress = $("col-progress");
  const token = state.token;
  let streaming = false;
  try {
    await sse(`/api/v1/collections/${encodeURIComponent(state.collection.id)}/summarize`, withAi({ language: "zh-CN", refresh: false }), (event, data) => {
      if (event === "stage") {
        if (progress) progress.textContent = data.message || "";
        if (data.stage === "aggregate") {
          streaming = true;
          state.collection.summary = "";
        }
      }
      if (event === "progress" && progress) progress.textContent = `已处理 ${data.done || 0}/${data.total || 0}`;
      if (event === "delta") {
        if (!streaming) {
          streaming = true;
          state.collection.summary = "";
        }
        state.collection.summary += data.text || "";
        const host = $("col-summary");
        if (host) {
          host.replaceChildren();
          renderMarkdown(state.collection.summary, host);
        }
      }
      if (event === "summary") {
        state.collection.summary = data.text || state.collection.summary;
        const host = $("col-summary");
        if (host) {
          host.replaceChildren();
          renderMarkdown(state.collection.summary, host);
        }
      }
    }, job("collection-sum"));
    if (token === state.token) toast("合集总览已生成");
  } catch (error) {
    if (error.name !== "AbortError") toast(error.message);
  }
}

function selectTab(tab) {
  state.tab = tab;
  state.editing = false;
  paintTabs();
  paintTools();
  paintDoc();
  if (tab === "translate") ensureTranslate(false);
  if (tab === "highlights" && !state.highlights) ensureHighlights(false);
  if (tab === "frames" && !state.shots.length) ensureFrames(false);
}

async function addToCollection(id) {
  if (!state.url) {
    toast("请先打开一个视频");
    return;
  }
  try {
    await api(`/api/v1/collections/${encodeURIComponent(id)}/items`, {
      method: "POST",
      body: JSON.stringify({ url: state.url }),
    });
    toast("已加入合集");
    await refreshCollections();
  } catch (error) {
    toast(error.message);
  }
}

function openAddMenu(anchor) {
  const menu = h("div");
  if (!state.collections.length) menu.append(h("div", { class: "menu-note", text: "还没有合集，先在左侧新建。" }));
  for (const item of state.collections) {
    menu.append(h("button", { type: "button", "data-act": "pick-collection", "data-id": item.id, text: item.name }));
  }
  menu.append(h("button", { type: "button", "data-act": "toggle-create", text: "新建合集" }));
  togglePop(anchor, menu);
}

async function deleteCollection(id, name) {
  if (!id) return;
  if (!confirm(`删除合集「${name || "未命名"}」？刷新后本来也不会留下。`)) return;
  await api(`/api/v1/collections/${encodeURIComponent(id)}`, { method: "DELETE" });
  delete collectionChats[id];
  if (state.collection?.id === id) actions.home();
  await refreshCollections();
  toast("已删除合集");
}

async function removeCollectionItem(url) {
  if (!state.collection || !url) return;
  const data = await api(`/api/v1/collections/${encodeURIComponent(state.collection.id)}/items`, {
    method: "DELETE",
    body: JSON.stringify({ url }),
  });
  state.collection = data;
  paintCollection();
  await refreshCollections();
}

function openCollectionMenu(anchor) {
  const id = anchor.dataset.id;
  const name = anchor.dataset.name || "";
  document.querySelectorAll(".side-row.menu-open").forEach((el) => el.classList.remove("menu-open"));
  anchor.closest(".side-row")?.classList.add("menu-open");
  const button = h("button", {
    type: "button",
    class: "danger",
    "data-act": "delete-collection",
    "data-id": id,
    "data-name": name,
  });
  button.append(icon("trash"), h("span", { text: "删除合集" }));
  togglePop(anchor, h("div", { class: "item-menu" }, button), true);
}

function openHistoryMenu(anchor) {
  const url = anchor.dataset.url;
  const item = loadHistory().find((row) => row.url === url);
  if (!item) return;
  document.querySelectorAll(".side-row.menu-open").forEach((el) => el.classList.remove("menu-open"));
  anchor.closest(".side-row")?.classList.add("menu-open");
  const menu = h("div", { class: "item-menu" });
  const row = (act, label, name, danger) => {
    const button = h("button", {
      type: "button",
      class: danger ? "danger" : "",
      "data-act": act,
      "data-url": url,
    });
    button.append(icon(name), h("span", { text: label }));
    return button;
  };
  menu.append(
    row("history-rename", "重命名", "rename"),
    row("history-pin", item.pinned ? "取消置顶" : "置顶", "pin"),
    row("history-select", "多选", "select"),
    row("history-forget", "从最近移除", "trash", true),
  );
  togglePop(anchor, menu, true);
}

function openDocMenu(anchor) {
  const menu = h("div");
  const items = [
    ["download-video", "下载视频"],
    ["export", "导出"],
    ["mind", "思维导图"],
    ["regenerate", "重新总结"],
  ];
  for (const [act, label] of items) {
    menu.append(h("button", {
      type: "button",
      "data-act": act,
      "data-pop": act === "export" ? "export" : null,
      text: label,
    }));
  }
  togglePop(anchor, menu);
}

function openExportMenu(anchor) {
  const menu = h("div");
  const items = [
    ["export-md", "Markdown 笔记"],
    ["export-txt", "纯文本 TXT"],
    ["export-srt", "字幕 SRT"],
    ["export-srt-bi", "双语 SRT"],
    ["download-video", "下载视频"],
    ["download-audio", "下载音频"],
    ["article", "改写成文章"],
  ];
  for (const [act, label] of items) menu.append(h("button", { type: "button", "data-act": act, text: label }));
  togglePop(anchor, menu);
}

function seriesCountFor(url) {
  const episodes = state.series?.episodes || [];
  const fromContent = Number(state.content?.pageCount) || 0;
  if (episodes.length < 2) return fromContent;
  const bvid = bvidOf(url, state.content?.videoId);
  if (!bvid) return episodes.length;
  const sameVideo = state.series?.bvid === bvid || episodes.some((ep) => ep.bvid === bvid || bvidOf(ep.url) === bvid);
  return sameVideo ? episodes.length : fromContent;
}

function sameEpisode(episode, url) {
  if (!episode || !url) return false;
  if (episode.url === url) return true;
  return bvidOf(episode.url) && bvidOf(episode.url) === bvidOf(url) && pageFrom(episode.url) === pageFrom(url);
}

async function loadSeries(url, token) {
  if (!/bilibili\.com|b23\.tv/i.test(url) && !/BV[0-9A-Za-z]{10}/.test(url)) return;
  try {
    const data = await api("/api/v1/videos/episodes", {
      method: "POST",
      body: JSON.stringify({ url }),
    });
    const saved = sessions.get(normalizeInput(url));
    if (saved && token === saved.token) saved.series = data;
    if (token !== state.token) return;
    if (!data?.episodes || data.episodes.length < 2) return;
    state.series = data;
    paintMeta();
  } catch { /* 单集或暂时拉不到选集时，当前视频照常打开 */ }
}

async function submitComposer(raw) {
  const text = String(raw || "").trim();
  if (!text) {
    toast("请输入视频链接");
    return;
  }
  const button = document.querySelector("#url-form button");
  if (button) {
    button.disabled = true;
    button.textContent = "正在识别…";
  }
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 20000);
  try {
    const data = await api("/api/v1/videos/resolve", {
      method: "POST",
      body: JSON.stringify({ text }),
      signal: ctrl.signal,
    });
    const urls = data.urls || [];
    const episodes = data.series?.episodes || [];
    // 不管是不是合集，提交后都先弹出选集面板：单集为一行，合集/多链接为多行。
    if (episodes.length >= 1) {
      state.series = data.series;
      openSeriesPicker(data.series, urls[0] || "");
      return;
    }
    if (urls.length > 1) {
      openSeriesPicker({
        title: "多个视频",
        author: "",
        episodes: urls.map((url, index) => ({
          page: index + 1,
          title: url.replace(/^https?:\/\//, ""),
          url,
          duration: 0,
        })),
      }, "");
      return;
    }
    if (urls.length === 1) {
      openSeriesPicker({
        title: "",
        author: "",
        cover: "",
        duration: 0,
        episodes: [{
          page: 1,
          title: urls[0].replace(/^https?:\/\//, ""),
          url: urls[0],
          duration: 0,
        }],
      }, urls[0]);
      return;
    }
    toast("没有识别到视频链接");
  } catch (error) {
    if (error.name === "AbortError") toast("识别链接超时，请再试一次");
    else toast(error.message);
  } finally {
    clearTimeout(timer);
    const again = document.querySelector("#url-form button");
    if (again) {
      again.disabled = false;
      again.textContent = "提取文字";
    }
  }
}

function selectedEpisodeUrls() {
  const episodes = state.picker?.series?.episodes || [];
  return episodes.filter((ep) => state.picker.checked.has(ep.url)).map((ep) => ep.url);
}

function updateSeriesCount() {
  const node = $("series-count");
  if (!node || !state.picker) return;
  const episodes = state.picker.series.episodes || [];
  const selected = episodes.filter((ep) => state.picker.checked.has(ep.url));
  const seconds = selected.reduce((sum, ep) => sum + (Number(ep.duration) || 0), 0);
  node.textContent = `已选 ${selected.length} / ${episodes.length}${seconds ? ` · ${fmt(seconds)}` : ""}`;
  paintSeriesRunning();
}

function seriesRowIndex(data, submitted) {
  const episodes = state.picker?.series?.episodes || [];
  const candidates = [data?.url, data?.sourceUrl, submitted?.[data?.index]].filter(Boolean);
  for (const url of candidates) {
    const found = episodes.findIndex((ep) => ep.url === url);
    if (found >= 0) return found;
  }
  return Number.isInteger(data?.index) ? data.index : -1;
}

function setEpStatus(index, text, kind) {
  const meta = document.querySelector(`.series-row[data-i="${index}"] .ep-meta`);
  if (!meta) return;
  const dur = Number(meta.dataset.dur) || 0;
  meta.textContent = dur ? `${fmt(dur)} · ${text}` : text;
  meta.classList.remove("ok", "err", "run");
  if (kind) meta.classList.add(kind);
}

function setSeriesProgress(pct, message) {
  const wrap = $("series-load");
  if (wrap) wrap.hidden = false;
  const bar = $("series-bar");
  if (bar) bar.style.width = `${Math.max(0, Math.min(100, Number(pct) || 0))}%`;
  const label = $("series-status");
  if (label) label.textContent = message || "";
}

function paintSeriesRunning() {
  const running = !!state.picker?.running;
  const selected = state.picker ? selectedEpisodeUrls().length : 0;
  for (const id of ["series-extract", "series-download"]) {
    const node = $(id);
    if (!node) continue;
    node.hidden = running;
    node.disabled = running || selected === 0;
  }
  const stop = $("series-stop");
  if (stop) stop.hidden = !running;
  for (const id of ["series-all", "series-none"]) {
    const node = $(id);
    if (node) node.disabled = running;
  }
  document.querySelectorAll(".series-list .ep-check").forEach((el) => {
    el.disabled = running;
  });
}

function clearSeriesRunway() {
  const wrap = $("series-load");
  if (wrap) wrap.hidden = true;
  const bar = $("series-bar");
  if (bar) bar.style.width = "0%";
  const label = $("series-status");
  if (label) label.textContent = "";
  document.querySelectorAll(".series-row .ep-meta.run").forEach((meta) => {
    const dur = Number(meta.dataset.dur) || 0;
    meta.textContent = dur ? fmt(dur) : "";
    meta.classList.remove("ok", "err", "run");
  });
}

async function downloadSelected(urls) {
  const list = [...new Set((urls || []).filter(Boolean))];
  if (!list.length) {
    toast("请先选择要下载的视频");
    return;
  }
  if (list.length === 1) {
    const ui = progressToast("正在准备视频…");
    const title = titleForUrl(list[0]);
    try {
      const file = await fetchDownload(list[0], "video", job("history-download"), (message, pct) => {
        ui.update(message || "正在准备视频…", pct);
      }, title);
      saveDownloadedFile(file, "video", title);
      toast("视频已开始保存，请留意浏览器下载");
    } catch (error) {
      if (error.name === "AbortError") toast("已取消下载");
      else toast(error.message || "视频下载失败");
    } finally {
      ui.close();
    }
    return;
  }
  toast(`正在下载 ${list.length} 个视频，完成后会打包保存`, 30000);
  let archive = null;
  let failed = 0;
  try {
    await sse("/api/v1/videos/download-batch", {
      urls: list,
      kind: "video",
      refresh: !!state.ignoreCache,
      filename: "所选视频",
      titles: titlesFor(list),
    }, (event, data) => {
      if (event === "archive") archive = data;
      else if (event === "item" && data.status !== "done") failed += 1;
      else if (event === "progress" && data.message) toast(data.message, 30000);
    }, job("history-download"));
    if (archive?.url) {
      triggerBrowserDownload(archive.url, archive.filename || "所选视频.zip");
      const saved = Number(archive.count) || 1;
      const label = saved > 1 ? "压缩包已开始保存" : "视频已开始保存";
      toast(failed ? `${label}，${failed} 个下载失败` : label);
    } else if (failed) {
      toast(`${failed} 个视频下载失败`);
    } else {
      toast("没有可下载的视频");
    }
  } catch (error) {
    if (error.name === "AbortError") toast("已取消下载");
    else toast(error.message);
  }
}

function triggerBrowserDownload(url, filename) {
  const saved = filename || "";
  const local = typeof url === "string" && (url.startsWith("/static/downloads/") || url.startsWith("static/downloads/"));
  const href = local && saved
    ? `/api/v1/videos/attachment?${new URLSearchParams({ url, filename: saved })}`
    : url;
  const link = h("a", { href, download: saved });
  document.body.append(link);
  link.click();
  setTimeout(() => link.remove(), 1000);
}

// 选集面板里单集下载：复用面板底部的进度条与行内状态，失败/成功都有明确提示。
async function downloadEpisode(url, index) {
  if (!state.picker) return;
  if (state.picker.running) {
    toast("正在处理中，请先等待或点击停止");
    return;
  }
  state.picker.running = true;
  paintSeriesRunning();
  if (Number.isInteger(index)) setEpStatus(index, "准备中", "run");
  setSeriesProgress(0, "正在准备下载…");
  const signal = job("batch");
  const title = Number.isInteger(index) ? (state.picker.series?.episodes?.[index]?.title || "") : titleForUrl(url);
  try {
    const file = await fetchDownload(url, "video", signal, (message, pct) => {
      setSeriesProgress(pct, message);
      if (Number.isInteger(index)) {
        setEpStatus(index, pct != null ? `下载中 ${Math.round(Number(pct))}%` : "准备中", "run");
      }
    }, title);
    saveDownloadedFile(file, "video", title);
    if (Number.isInteger(index)) setEpStatus(index, "已保存", "ok");
    setSeriesProgress(100, "下载完成，已开始保存");
    toast("视频已开始保存，请留意浏览器下载");
  } catch (error) {
    if (error.name === "AbortError") {
      if (Number.isInteger(index)) setEpStatus(index, "已停止", "err");
      setSeriesProgress(0, "已停止");
      toast("已停止");
    } else {
      if (Number.isInteger(index)) setEpStatus(index, "下载失败", "err");
      setSeriesProgress(0, `下载失败：${error.message}`);
      toast(error.message || "下载失败");
    }
  } finally {
    if (state.picker) {
      state.picker.running = false;
      paintSeriesRunning();
    }
  }
}

function openSeriesPicker(series, sourceUrl) {
  const episodes = Array.isArray(series?.episodes) ? series.episodes : [];
  if (episodes.length < 1) {
    toast("没有可处理的视频");
    return;
  }
  if (series?.bvid) state.series = series;
  state.picker = {
    series,
    sourceUrl: sourceUrl || "",
    checked: new Set(episodes.map((ep) => ep.url)),
    running: false,
  };
  const list = h("div", { class: "series-list", id: "series-list" });
  let section = "";
  episodes.forEach((ep, index) => {
    if (ep.section && ep.section !== section) {
      section = ep.section;
      list.append(h("div", { class: "series-section", text: ep.section }));
    }
    const row = h("div", {
      class: sameEpisode(ep, sourceUrl) ? "series-row on" : "series-row",
      "data-i": String(index),
    });
    const box = h("input", {
      type: "checkbox",
      class: "ep-check",
      id: `ep-${index}`,
      "data-url": ep.url,
      checked: true,
    });
    const meta = h("span", {
      class: "ep-meta",
      "data-dur": String(ep.duration || 0),
      text: ep.duration ? fmt(ep.duration) : "",
    });
    row.append(
      box,
      h("label", { class: "ep-label", for: `ep-${index}` },
        h("span", { class: "ep-title", text: ep.title || ep.url }),
        meta),
    );
    list.append(row);
  });
  const total = episodes.reduce((sum, ep) => sum + (Number(ep.duration) || 0), 0);
  const countText = episodes.length > 1 ? `${episodes.length} 集` : "1 个视频";
  const hint = `${countText}${total ? ` · ${fmt(total)}` : ""}。勾选要处理的内容，再点右下角「提取」或「下载」。`;
  const dialog = h("div", { class: "dialog series-dialog" },
    h("div", { class: "series-head" },
      h("div", { class: "dialog-head" },
        h("h3", { text: series.title || episodes[0]?.title || "选集" }),
        h("button", { class: "icon-btn", type: "button", "data-act": "close-modal", text: "×" })),
      h("p", { class: "muted", text: hint }),
      h("div", { class: "series-tools" },
        h("button", { type: "button", id: "series-all", "data-act": "series-all", text: "全选" }),
        h("button", { type: "button", id: "series-none", "data-act": "series-none", text: "全不选" }),
        h("span", { id: "series-count" }))),
    list,
    h("div", { class: "series-foot" },
      h("div", { class: "series-progress" },
        h("div", { id: "series-load", class: "progress", hidden: "hidden" }, h("span", { id: "series-bar" })),
        h("p", { id: "series-status", class: "hint" })),
      h("div", { class: "series-actions" },
        h("button", { type: "button", id: "series-stop", class: "ghost", "data-act": "series-stop", hidden: "hidden", text: "停止" }),
        h("button", { type: "button", id: "series-extract", class: "primary", "data-act": "series-extract", text: "提取" }),
        h("button", { type: "button", id: "series-download", class: "ghost", "data-act": "series-download", text: "下载" }))));
  openModal(dialog);
  updateSeriesCount();
  list.querySelector(".series-row.on")?.scrollIntoView({ block: "center" });
}

function selectedEpisodes() {
  const series = state.picker?.series;
  const episodes = series?.episodes || [];
  return episodes.filter((ep) => state.picker.checked.has(ep.url));
}

async function createSeriesCollection(options = {}) {
  const series = state.picker?.series;
  const episodes = selectedEpisodes();
  if (!episodes.length) {
    toast("请先勾选要放进合集的分集");
    return null;
  }
  const created = await api("/api/v1/collections/import", {
    method: "POST",
    body: JSON.stringify({
      name: series.title || "合集",
      author: series.author || "",
      cover: series.cover || "",
      items: episodes.map((ep) => ({
        url: ep.url,
        title: ep.title || ep.url,
        author: ep.author || series.author || "",
        cover: ep.cover || series.cover || "",
        duration: Number(ep.duration) || 0,
      })),
    }),
  });
  await refreshCollections();
  if (options.open) {
    closeModal();
    if (created?.id) await openCollection(created.id);
  }
  return created;
}

async function runSeriesJob(mode) {
  const urls = selectedEpisodeUrls();
  if (!state.picker) return;
  if (!urls.length) {
    toast("请先勾选要处理的分集");
    return;
  }
  if (urls.length > 200) {
    toast("一次最多处理 200 集");
    return;
  }
  if (urls.length === 1 && mode === "extract") {
    const url = urls[0];
    closeModal();
    openUrl(url, { refresh: state.ignoreCache });
    return;
  }
  if (urls.length === 1 && mode === "download") {
    const index = (state.picker.series.episodes || []).findIndex((ep) => ep.url === urls[0]);
    return downloadEpisode(urls[0], index >= 0 ? index : undefined);
  }
  state.picker.running = true;
  paintSeriesRunning();
  setSeriesProgress(0, mode === "download" ? "开始下载…" : "开始提取…");
  let stopped = false;
  const signal = job("batch");
  if (mode === "extract" && urls.length > 1) {
    try {
      const created = await createSeriesCollection({ open: false });
      if (created?.name && state.picker && !signal.aborted) toast(`已放入合集「${created.name}」`);
    } catch (error) {
      if (error.name !== "AbortError" && !signal.aborted) toast(error.message);
    }
  }
  if (!state.picker || signal.aborted) {
    if (state.picker) {
      state.picker.running = false;
      clearSeriesRunway();
      paintSeriesRunning();
      toast("已停止");
    }
    return;
  }
  let archive = null;
  try {
    if (mode === "download") {
      await sse("/api/v1/videos/download-batch", {
        urls,
        kind: "video",
        refresh: !!state.ignoreCache,
        filename: state.picker.series.title || "选集",
        titles: titlesFor(urls),
      }, (event, data) => {
        const row = seriesRowIndex(data, urls);
        if (event === "progress") {
          setSeriesProgress(data.pct, data.message || data.detail || "");
          if (row >= 0) setEpStatus(row, data.detail || "下载中", "run");
        } else if (event === "item") {
          setEpStatus(
            row,
            data.status === "done" ? "已下载" : (data.message || "失败"),
            data.status === "done" ? "ok" : "err",
          );
        } else if (event === "archive") {
          archive = data;
        }
      }, signal);
      if (archive?.url) {
        triggerBrowserDownload(archive.url, archive.filename || "选集.zip");
        toast(Number(archive.count) > 1 ? "压缩包已开始保存" : "视频已开始保存");
      }
    } else {
      await sse("/api/v1/videos/transcripts", { urls, refresh: !!state.ignoreCache }, (event, data) => {
        const row = seriesRowIndex(data, urls);
        if (event === "progress") {
          setSeriesProgress(data.pct, data.message || "");
          if (row >= 0) setEpStatus(row, data.detail || "提取中", "run");
        } else if (event === "item") {
          if (data.status === "done") {
            setEpStatus(row, data.count ? `已提取 · ${data.count} 句` : "已提取", "ok");
            remember({
              url: data.url,
              title: data.title,
              author: data.author,
              cover: data.cover,
              duration: data.duration,
            });
          } else {
            setEpStatus(row, data.message || "失败", "err");
          }
        }
      }, signal);
      toast("提取完成");
      if (state.picker) setSeriesProgress(100, "提取完成");
    }
  } catch (error) {
    if (error.name === "AbortError") {
      stopped = true;
      toast("已停止");
    } else toast(error.message);
  } finally {
    if (state.picker) state.picker.running = false;
    if (stopped) clearSeriesRunway();
    if (state.picker) paintSeriesRunning();
  }
}

const actions = {
  "toggle-side"() {
    const panes = loadPanes();
    panes.side = !panes.side;
    savePanes(panes);
    applyPanes();
  },
  "toggle-doc"() {
    const panes = loadPanes();
    panes.doc = !panes.doc;
    savePanes(panes);
    applyPanes();
  },
  home() {
    captureVisible();
    state.view = "home";
    state.collection = null;
    setUrlParam("");
    paintHome();
    paintSide();
    $("url-input")?.focus();
  },
  tab(node) { selectTab(node.dataset.tab); },
  seek(node) { seek(node.dataset.t); },
  ask(node) { sendChat(node.dataset.q); },
  copy() { copyText(currentPlainText()); },
  share() {
    const link = `${location.origin}${location.pathname}?url=${encodeURIComponent(state.url)}`;
    copyText(link);
  },
  export(node) { openExportMenu(node); },
  "export-md"() { downloadText(`${safeName(state.content?.title)}.md`, exportMarkdown(), "text/markdown"); },
  "export-txt"() { downloadText(`${safeName(state.content?.title)}.txt`, currentPlainText(), "text/plain"); },
  "export-srt"() { downloadText(`${safeName(state.content?.title)}.srt`, exportSrt(false), "application/x-subrip"); },
  "export-srt-bi"() {
    if (!state.sentences.some((line) => line.translation)) {
      toast("还没有译文，先打开原文翻译");
      selectTab("translate");
      return;
    }
    downloadText(`${safeName(state.content?.title)}.bilingual.srt`, exportSrt(true), "application/x-subrip");
  },
  "download-video"() { downloadMedia("video"); },
  "download-audio"() { downloadMedia("audio"); },
  "open-series"() {
    if (state.series?.episodes?.length > 1) {
      openSeriesPicker(state.series, state.url);
      return;
    }
    return api("/api/v1/videos/episodes", {
      method: "POST",
      body: JSON.stringify({ url: state.url }),
    }).then((data) => {
      if (!data?.episodes || data.episodes.length < 2) {
        toast("这个视频没有分集");
        return;
      }
      state.series = data;
      openSeriesPicker(data, state.url);
    });
  },
  "series-all"() {
    if (!state.picker || state.picker.running) return;
    const episodes = state.picker.series.episodes || [];
    state.picker.checked = new Set(episodes.map((ep) => ep.url));
    document.querySelectorAll(".ep-check").forEach((box) => { box.checked = true; });
    updateSeriesCount();
  },
  "series-none"() {
    if (!state.picker || state.picker.running) return;
    state.picker.checked = new Set();
    document.querySelectorAll(".ep-check").forEach((box) => { box.checked = false; });
    updateSeriesCount();
  },
  "series-extract"() {
    if (!state.picker || state.picker.running) return;
    return runSeriesJob("extract");
  },
  "series-download"() {
    if (!state.picker || state.picker.running) return;
    return runSeriesJob("download");
  },
  "series-stop"() { jobs.batch?.abort(); },
  article() { runArticle(); },
  "edit-summary"() {
    if (!displaySummary() && !state.summary) {
      toast("总结还没生成");
      return;
    }
    state.tab = "summary";
    state.editing = !state.editing;
    paintTabs();
    paintTools();
    paintDoc();
  },
  "save-summary"() {
    const text = $("summary-editor")?.value ?? "";
    state.summaryEdit = text;
    summaryEdits[state.url] = text;
    state.editing = false;
    paintTools();
    paintDoc();
    paintMeta();
    paintSuggest();
    toast("已改好，刷新后不保留");
  },
  "cancel-summary"() {
    state.editing = false;
    paintTools();
    paintDoc();
  },
  "reset-summary"() {
    state.summaryEdit = null;
    delete summaryEdits[state.url];
    paintDoc();
    paintMeta();
    paintSuggest();
  },
  regenerate() {
    state.summaryEdit = null;
    delete summaryEdits[state.url];
    state.editing = false;
    state.tab = "summary";
    paintTabs();
    paintTools();
    runSummary(true);
  },
  mind() { openMind(); },
  fold(node) {
    const index = node.dataset.i;
    state.mindFold[index] = state.mindFold[index] === false;
    openMind();
  },
  "export-mind"() { downloadText(`${safeName(state.content?.title)}-mindmap.svg`, mindSvg(), "image/svg+xml"); },
  "chapter-mode"(node) {
    state.chapterMode = node.dataset.mode;
    state.chapterDetail = null;
    paintDoc();
  },
  "make-chapters"() { ensureChapters(!!state.chapterDetail); },
  "make-highlights"(node) { ensureHighlights(node.dataset.refresh === "1" || !!state.highlights); },
  "make-frames"(node) { ensureFrames(node.dataset.refresh === "1"); },
  "toggle-trans"() {
    state.onlyTrans = !state.onlyTrans;
    paintDoc();
  },
  "script-bilingual"() {
    state.onlyTrans = !state.onlyTrans;
    if (state.onlyTrans && !state.sentences.some((line) => line.translation)) ensureTranslate(false);
    else paintDoc();
  },
  "script-mode"(node) {
    state.scriptMode = node.dataset.mode;
    if (state.scriptMode === "polish") ensurePolish(false);
    else paintDoc();
  },
  proofread() { runProofread(); },
  "toggle-script-edit"() {
    state.scriptEdit = !state.scriptEdit;
    paintDoc();
  },
  shot(node) {
    seek(node.dataset.t);
    if (!node.dataset.url) return;
    openModal(h("div", { class: "dialog" },
      h("div", { class: "dialog-head" }, h("h3", { text: fmt(node.dataset.t) }), h("button", { class: "icon-btn", type: "button", "data-act": "close-modal", text: "×" })),
      h("img", { src: node.dataset.url, alt: "", style: "width:100%;border-radius:12px" })));
  },
  "add-collection"(node) { openAddMenu(node); },
  "pick-collection"(node) { addToCollection(node.dataset.id); },
  "toggle-create"() {
    state.creating = !state.creating;
    paintSide();
  },
  "open-collection"(node) { openCollection(node.dataset.id); },
  "open-history"(node) { openUrl(node.dataset.url); },
  "history-menu"(node) { openHistoryMenu(node); },
  "history-forget"(node) { dropHistory(node.dataset.url); },
  "collection-menu"(node) { openCollectionMenu(node); },
  "delete-collection"(node) {
    const id = node.dataset.id || state.collection?.id;
    const name = node.dataset.name || state.collection?.name || "";
    return deleteCollection(id, name);
  },
  "remove-collection-item"(node) { return removeCollectionItem(node.dataset.url); },
  "doc-more"(node) { openDocMenu(node); },
  "history-rename"(node) {
    state.selecting = false;
    state.renaming = node.dataset.url || "";
    paintSide();
  },
  "history-pin"(node) {
    const item = historyItems.find((row) => row.url === node.dataset.url);
    if (!item) return;
    const pinned = !item.pinned;
    patchHistory(item.url, { pinned, pinAt: pinned ? Date.now() : 0 });
  },
  "history-select"(node) {
    state.renaming = "";
    state.selecting = true;
    state.selected = new Set(node.dataset.url ? [node.dataset.url] : []);
    paintSide();
  },
  "history-toggle"(node) {
    const url = node.dataset.url;
    if (!url) return;
    if (state.selected.has(url)) state.selected.delete(url);
    else state.selected.add(url);
    paintSide();
  },
  "history-select-all"() {
    state.selected = new Set(loadHistory().map((item) => item.url).filter(Boolean));
    paintSide();
  },
  "history-select-none"() {
    state.selected = new Set();
    paintSide();
  },
  "history-download-selected"() {
    return downloadSelected([...state.selected]);
  },
  "history-select-done"() {
    state.selecting = false;
    state.selected.clear();
    paintSide();
  },
  settings() { openSettings(); },
  "close-modal"() { closeModal(); },
  "copy-article"() { copyText(state.article || ""); },
  "save-article"() { downloadText(`${safeName(state.content?.title)}-文章.md`, state.article || "", "text/markdown"); },
  "sum-collection"() { summarizeCollection(); },
  "toggle-col-list"() { setCollectionList(!state.collectionListOpen); },
};

document.body.addEventListener("pointerdown", spawnRipple);

window.addEventListener("resize", () => moveTabIndicator());

document.body.addEventListener("click", (event) => {
  if (event.target.id === "modal") {
    closeModal();
    return;
  }
  const actor = event.target.closest("[data-act]");
  if (!actor) {
    if (!event.target.closest("#pop")) closePop();
    return;
  }
  const name = actor.dataset.act;
  if (!["export", "add-collection", "history-menu", "doc-more", "collection-menu"].includes(name)) closePop();
  const action = actions[name];
  if (!action) return;
  try {
    const result = action(actor, event);
    if (result && typeof result.then === "function") result.catch((error) => toast(error.message));
  } catch (error) {
    toast(error.message);
  }
});

document.body.addEventListener("change", (event) => {
  const box = event.target.closest?.(".ep-check");
  if (!box || !state.picker || state.picker.running) return;
  if (box.checked) state.picker.checked.add(box.dataset.url);
  else state.picker.checked.delete(box.dataset.url);
  updateSeriesCount();
});

document.body.addEventListener("input", (event) => {
  if (event.target.id === "line-search") {
    state.scriptQuery = event.target.value;
    const body = $("doc-body");
    const top = body.scrollTop;
    const head = body.querySelector(".panel-head");
    [...body.children].forEach((child) => {
      if (child !== head) child.remove();
    });
    if (state.scriptMode === "polish") return;
    const mode = state.tab === "translate" ? (state.onlyTrans ? "translation" : "bilingual") : (state.onlyTrans ? "bilingual" : "script");
    renderLines(body, mode);
    body.scrollTop = top;
  }
  if (event.target.id === "focus-topics") state.focus = event.target.value;
});

document.body.addEventListener("submit", async (event) => {
  const form = event.target.closest("[data-act='create-collection']");
  if (!form) return;
  event.preventDefault();
  const name = new FormData(form).get("name");
  if (!String(name || "").trim()) return;
  try {
    const created = await api("/api/v1/collections", {
      method: "POST",
      body: JSON.stringify({ name: String(name).trim() }),
    });
    state.creating = false;
    if (state.url && created?.id) await addToCollection(created.id);
    else {
      await refreshCollections();
      if (created?.id) openCollection(created.id);
    }
  } catch (error) {
    toast(error.message);
  }
});

window.addEventListener("popstate", () => {
  const url = new URL(location.href).searchParams.get("url");
  if (url) openUrl(url, { push: false });
  else actions.home();
});

let spaceDropped = false;
function dropSpace() {
  if (spaceDropped) return;
  spaceDropped = true;
  fetch("/api/v1/space", {
    method: "DELETE",
    keepalive: true,
    headers: { "X-Space": spaceId },
  }).catch(() => {});
}
window.addEventListener("pagehide", dropSpace);

async function boot() {
  paintSide();
  paintHome();
  try {
    state.health = await api("/api/v1/health");
    paintSide();
  } catch { /* 服务未启动时仍显示首页 */ }
  await refreshCollections();
  const initial = new URL(location.href).searchParams.get("url");
  if (initial) openUrl(initial, { push: false });
}

boot();
window.__app = { state, openUrl, seek };
