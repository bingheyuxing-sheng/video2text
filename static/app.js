/* 内容工作台：总结、翻译、高光、字幕、画面、对话、章节、合集。 */

const AI_KEY = "video2text.ai.config";
const HIST_KEY = "video2text.history";
const CACHE_KEY = "video2text.ignoreCache";

const state = {
  view: "home",
  token: 0,
  url: "",
  ignoreCache: localStorage.getItem(CACHE_KEY) === "1",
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

function h(tag, props, ...kids) {
  const node = document.createElement(tag);
  if (props) {
    for (const [key, value] of Object.entries(props)) {
      if (value == null || value === false) continue;
      if (key === "class") node.className = value;
      else if (key === "text") node.textContent = value;
      else node.setAttribute(key, value === true ? "" : String(value));
    }
  }
  for (const kid of kids.flat()) {
    if (kid == null || kid === false) continue;
    node.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
  }
  return node;
}

const ICONS = {
  rename: '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>',
  pin: '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2.8 14.9 8.7 21.3 9.6 16.6 14.1 17.8 20.4 12 17.4 6.2 20.4 7.4 14.1 2.7 9.6 9.1 8.7 12 2.8"/></svg>',
  select: '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"><path d="M9 6h12M9 12h12M9 18h12"/><circle cx="4.5" cy="6" r="1.15" fill="currentColor" stroke="none"/><circle cx="4.5" cy="12" r="1.15" fill="currentColor" stroke="none"/><circle cx="4.5" cy="18" r="1.15" fill="currentColor" stroke="none"/></svg>',
  trash: '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h16"/><path d="M9 7V4.8h6V7"/><path d="M7.2 7l.8 13h8l.8-13"/><path d="M10 11v6M14 11v6"/></svg>',
};

function icon(name) {
  const span = h("span", { class: "mi", "aria-hidden": "true" });
  span.innerHTML = ICONS[name] || "";
  return span;
}

function fmt(sec) {
  sec = Math.max(0, Math.floor(Number(sec) || 0));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  const p = (n) => String(n).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(s)}` : `${p(m)}:${p(s)}`;
}

function srtStamp(sec) {
  const whole = Math.max(0, Number(sec) || 0);
  const ms = Math.round((whole % 1) * 1000);
  const base = Math.floor(whole);
  const h = Math.floor(base / 3600);
  const m = Math.floor((base % 3600) / 60);
  const s = base % 60;
  const p = (n, w = 2) => String(n).padStart(w, "0");
  return `${p(h)}:${p(m)}:${p(s)},${p(ms, 3)}`;
}

function fmtDate(value) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  const p = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())}`;
}

function safeName(name) {
  return (name || "视频").replace(/[\\/:*?"<>|]/g, " ").trim().slice(0, 48) || "视频";
}

function loadJson(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : fallback;
  } catch {
    return fallback;
  }
}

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

function abortAll() {
  for (const ctrl of Object.values(jobs)) ctrl.abort();
}

async function readError(res) {
  try {
    const data = await res.json();
    if (data && data.error) return data.error;
  } catch { /* 非 JSON 错误体 */ }
  return `请求失败 HTTP ${res.status}`;
}

async function api(path, options = {}) {
  const res = await fetch(path, {
    ...options,
    headers: { "Content-Type": "application/json", ...(options.headers || {}) },
  });
  if (!res.ok) throw new Error(await readError(res));
  if (res.status === 204) return null;
  const text = await res.text();
  return text ? JSON.parse(text) : null;
}

function parseSseBlock(block) {
  let event = "message";
  const data = [];
  for (const line of block.split(/\r?\n/)) {
    if (!line || line.startsWith(":")) continue;
    if (line.startsWith("event:")) event = line.slice(6).trim();
    else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
  }
  if (!data.length) return null;
  try {
    return { event, data: JSON.parse(data.join("\n")) };
  } catch {
    return null;
  }
}

async function sse(path, body, onEvent, signal) {
  const res = await fetch(path, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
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

function editStorageKey(url) {
  return `video2text.summaryEdit.${url}`;
}

function lineEditKey(url) {
  return `video2text.lineEdits.${url}`;
}

function applyLineEdits() {
  const edits = loadJson(lineEditKey(state.url), {});
  state.sentences.forEach((line, index) => {
    if (typeof edits[index] === "string") line.text = edits[index];
  });
}

function saveLineEdit(index, text) {
  const edits = loadJson(lineEditKey(state.url), {});
  edits[index] = text;
  localStorage.setItem(lineEditKey(state.url), JSON.stringify(edits));
  if (state.sentences[index]) state.sentences[index].text = text;
}

function trimHistory(list) {
  const pinned = list.filter((item) => item.pinned).sort((a, b) => (b.pinAt || 0) - (a.pinAt || 0));
  const rest = list.filter((item) => !item.pinned).sort((a, b) => (b.at || 0) - (a.at || 0));
  return [...pinned, ...rest].slice(0, 20);
}

function loadHistory() {
  return trimHistory(loadJson(HIST_KEY, []));
}

function saveHistory(list) {
  localStorage.setItem(HIST_KEY, JSON.stringify(trimHistory(list)));
  paintSide();
}

function patchHistory(url, patch) {
  saveHistory(loadJson(HIST_KEY, []).map((item) => (item.url === url ? { ...item, ...patch } : item)));
}

// 删除后短时间内抑制在途请求把这条视频写回「最近」，过期后照常记录。
const FORGET_TTL = 30000;

function markForgotten(urls) {
  if (!state.forgotten) state.forgotten = new Map();
  const until = Date.now() + FORGET_TTL;
  (urls || []).filter(Boolean).forEach((url) => state.forgotten.set(url, until));
}

function unmarkForgotten(urls) {
  (urls || []).forEach((url) => state.forgotten?.delete(url));
}

function isForgotten(url) {
  const until = state.forgotten?.get(url);
  if (!until) return false;
  if (Date.now() < until) return true;
  state.forgotten.delete(url);
  return false;
}

async function forgetVideos(urls) {
  const list = [...new Set((urls || []).filter(Boolean))];
  if (!list.length) return;
  const active = list.includes(state.url);
  markForgotten(list);
  try {
    await api("/api/v1/videos/forget", {
      method: "POST",
      body: JSON.stringify({ urls: list }),
    });
  } catch (error) {
    unmarkForgotten(list);
    toast(`删除失败：${error.message}`);
    return;
  }
  state.selected.clear();
  state.selecting = false;
  removeHistory(list);
  if (active) {
    jobs.transcript?.abort();
    state.token += 1;
    state.url = "";
    state.view = "home";
    state.collection = null;
    setUrlParam("");
    paintHome();
  }
  await refreshCollections();
  toast(list.length > 1 ? `已删除 ${list.length} 条，合集和本机文件已一起清掉` : "已删除，本机文件已清掉");
}

function removeHistory(urls) {
  const drop = new Set(urls.filter(Boolean));
  saveHistory(loadJson(HIST_KEY, []).filter((item) => !drop.has(item.url)));
}

function remember(content) {
  if (!content?.url || isForgotten(content.url)) return;
  const prev = loadJson(HIST_KEY, []).find((item) => item.url === content.url);
  const list = loadJson(HIST_KEY, []).filter((item) => item.url !== content.url);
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
  const item = loadJson(HIST_KEY, []).find((row) => row.url === url);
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

function renderMarkdown(markdown, root) {
  const lines = String(markdown || "").split("\n");
  let list = null;
  let tagMode = false;
  const endList = () => {
    list = null;
  };
  for (const line of lines) {
    const heading = /^(#{1,4})\s+(.*)$/.exec(line);
    if (heading) {
      endList();
      tagMode = heading[2].trim() === "标签";
      const node = h(heading[1].length <= 2 ? "h3" : "h4");
      textWithTimes(heading[2], node);
      root.append(node);
      continue;
    }
    if (tagMode && line.trim()) {
      const wrap = h("div", { class: "tags" });
      for (const tag of line.split(/[\s,，、#]+/).filter(Boolean)) {
        wrap.append(h("span", { class: "tag", text: `#${tag}` }));
      }
      root.append(wrap);
      tagMode = false;
      continue;
    }
    const item = /^\s*[-*]\s+(.*)$/.exec(line);
    if (item) {
      if (!list) {
        list = h("ul");
        root.append(list);
      }
      const li = h("li");
      textWithTimes(item[1], li);
      list.append(li);
      continue;
    }
    const ordered = /^\s*\d+[.)]\s+(.*)$/.exec(line);
    if (ordered) {
      if (!list || list.tagName !== "OL") {
        list = h("ol");
        root.append(list);
      }
      const li = h("li");
      textWithTimes(ordered[1], li);
      list.append(li);
      continue;
    }
    if (!line.trim()) {
      endList();
      continue;
    }
    endList();
    const p = h("p");
    textWithTimes(line, p);
    root.append(p);
  }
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
const PANE_KEY = "video2text.panes";

function loadPanes() {
  const saved = loadJson(PANE_KEY, {});
  return { side: !!saved.side, doc: !!saved.doc };
}

function savePanes(panes) {
  localStorage.setItem(PANE_KEY, JSON.stringify(panes));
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
  if (!state.collections.length) scroll.append(h("div", { class: "side-item" }, h("span", { text: "还没有合集" })));
  for (const item of state.collections) {
    scroll.append(h("button", {
      class: `side-item${state.collection?.id === item.id ? " on" : ""}`,
      type: "button",
      "data-act": "open-collection",
      "data-id": item.id,
    }, h("b", { text: item.name }), h("span", { text: `${item.itemCount || 0} 个视频` })));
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
      h("button", {
        class: "text-btn danger",
        type: "button",
        "data-act": "history-delete-selected",
        disabled: count ? null : "disabled",
        text: "删除",
      }),
      h("button", { class: "text-btn", type: "button", "data-act": "history-select-done", text: "完成" })));
  }
  if (!history.length) scroll.append(h("div", { class: "side-item" }, h("span", { text: "打开过的视频会记在这里" })));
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
    h("textarea", { id: "url-input", rows: "1", placeholder: "粘贴链接或一次粘贴多条。哔哩哔哩多分集会列出全部选集" }),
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
    localStorage.setItem(CACHE_KEY, state.ignoreCache ? "1" : "0");
    submitComposer($("url-input").value);
  });
  input?.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      form.requestSubmit();
    }
  });
  input?.addEventListener("input", () => {
    input.style.height = "auto";
    input.style.height = `${Math.min(input.scrollHeight, 140)}px`;
  });
}

function mountVideo() {
  const main = h("main", { id: "main", class: "workspace" });
  const stage = rise(h("section", { class: "stage" }), "0.04s");
  stage.append(
    h("div", { class: "player", id: "player" },
      h("iframe", { id: "player-frame", allow: "autoplay; fullscreen", allowfullscreen: "true", referrerpolicy: "no-referrer" }),
      h("video", { id: "player-video", controls: "controls", playsinline: "true", hidden: "hidden" }),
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

function paintPlayer() {
  const frame = $("player-frame");
  const video = $("player-video");
  const fallback = $("player-fallback");
  const playUrl = isDouyin() ? douyinPlaySrc() : "";
  if (playUrl && video) {
    if (frame) {
      frame.hidden = true;
      frame.removeAttribute("src");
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
    video.removeAttribute("src");
  }
  if (!frame) return;
  const src = playerSrc(state.url, 0);
  if (src) {
    if (frame.dataset.base !== src) {
      frame.dataset.base = src;
      frame.src = src;
    }
    frame.hidden = false;
    if (fallback) fallback.hidden = true;
  } else if (fallback) {
    frame.hidden = true;
    fallback.hidden = !state.content?.cover;
    fallback.src = state.content?.cover || "";
  }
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
  renderMarkdown(text, body);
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

function seek(time) {
  state.time = Math.max(0, Number(time) || 0);
  const video = $("player-video");
  if (video && !video.hidden && video.src) {
    try {
      video.currentTime = state.time;
    } catch {
      /* ignore */
    }
  } else {
    const frame = $("player-frame");
    const src = playerSrc(state.url, state.time);
    if (frame && src) frame.src = src;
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
  abortAll();
  const token = ++state.token;
  resetVideo();
  state.url = url;
  state.view = "video";
  state.collection = null;
  state.summaryEdit = localStorage.getItem(editStorageKey(url));
  state.messages = loadJsonSession(`video2text.chat.${url}`);
  if (options.push !== false) setUrlParam(url);
  enterVideo();
  loadSeries(url, token);
  try {
    await sse("/api/v1/videos/transcript", withAi({ url, refresh: !!(options.refresh || state.ignoreCache) }), (event, data) => {
      if (token !== state.token) return;
      if (event === "meta") {
        state.content = data.content || {};
        if (state.content.url) state.url = state.content.url;
        if (Array.isArray(state.content.chapters)) state.chapters = state.content.chapters;
        remember(state.content);
        paintMeta();
        paintPlayer();
        setUrlParam(state.url);
      } else if (event === "stage" || event === "progress") {
        const known = Number(data.pct);
        const pct = Number.isFinite(known) ? known : (data.stage === "asr" ? 32 : 14);
        setStatus(data.message || "正在处理…", "run", pct);
      } else if (event === "transcript") {
        state.sentences = (data.lines || []).map((line) => ({
          start: Number(line.start) || 0,
          end: Number(line.end) || 0,
          text: line.text || "",
          source: line.text || "",
          translation: "",
        }));
        applyLineEdits();
        paintMeta();
        if (state.tab === "script" || state.tab === "translate") paintDoc();
      }
    }, job("transcript"));
  } catch (error) {
    if (error.name === "AbortError" || token !== state.token) return;
    state.error = error.message;
    setStatus("解析失败", "err");
    paintDoc();
    return;
  }
  if (token !== state.token) return;
  if (!state.sentences.length) {
    state.error = "没有获取到字幕内容";
    setStatus(state.error, "err");
    paintDoc();
    return;
  }
  setStatus("转写完成", "ok");
  await runSummary(!!(options.refresh || state.ignoreCache), token);
}

async function runSummary(refresh, token = state.token) {
  state.busy.summary = true;
  state.summary = "";
  setStatus("正在生成总结…", "run", 96);
  paintDoc();
  try {
    await sse("/api/v1/videos/analyze", withAi({ url: state.url, refresh: !!refresh }), (event, data) => {
      if (token !== state.token) return;
      if (event === "meta" && data.content) {
        state.content = { ...state.content, ...data.content };
        paintMeta();
      } else if (event === "delta") {
        state.summary += data.text || "";
        if (state.tab === "summary" && !state.editing) paintDoc();
      } else if (event === "summary") {
        state.summary = data.text || state.summary;
        if (state.tab === "summary" && !state.editing) paintDoc();
        paintMeta();
        paintSuggest();
      } else if (event === "chapters") {
        state.chapters = Array.isArray(data.chapters) ? data.chapters : [];
        if (state.tab === "chapters") paintDoc();
      } else if (event === "stage") {
        setStatus(data.message || "正在生成总结…", "run", 96);
      }
    }, job("summary"));
    if (token !== state.token) return;
    setStatus("总结完成", "ok");
    paintSuggest();
  } catch (error) {
    if (error.name === "AbortError" || token !== state.token) return;
    state.error = error.message;
    setStatus("总结失败", "err");
    if (state.tab === "summary") paintDoc();
  } finally {
    state.busy.summary = false;
  }
}

function loadJsonSession(key) {
  try {
    return JSON.parse(sessionStorage.getItem(key) || "[]");
  } catch {
    return [];
  }
}

function chatHistory(list) {
  const copy = list.slice();
  const last = copy[copy.length - 1];
  if (last && last.role === "assistant" && !last.content) copy.pop();
  return copy.filter((item) => item.content);
}

function saveChat() {
  sessionStorage.setItem(`video2text.chat.${state.url}`, JSON.stringify(state.messages.filter((item) => item.content)));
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
      paintChat();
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
        data.lines.forEach((line, index) => {
          if (state.sentences[index] && line.translation) state.sentences[index].translation = line.translation;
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

function startFileDownload(kind, fileUrl) {
  let frame = $("download-frame");
  if (!frame) {
    frame = h("iframe", { id: "download-frame", name: "download-frame" });
    frame.style.display = "none";
    document.body.append(frame);
    frame.addEventListener("load", () => {
      let text = "";
      try {
        text = (frame.contentDocument?.body?.innerText || "").trim();
      } catch {
        return;
      }
      if (!text) return;
      let message = text;
      try {
        const data = JSON.parse(text);
        if (data.error) message = data.error;
      } catch { /* 接口用纯文本返回错误时直接显示 */ }
      toast(message);
    });
  }
  const form = h("form", { method: "POST", action: "/api/v1/videos/file", target: "download-frame" });
  form.style.display = "none";
  const url = h("input", { type: "hidden", name: "url" });
  url.value = fileUrl || state.url;
  const kindInput = h("input", { type: "hidden", name: "kind" });
  kindInput.value = kind;
  form.append(url, kindInput);
  document.body.append(form);
  form.submit();
  form.remove();
}

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("已复制");
  } catch {
    toast("复制失败，请检查浏览器权限");
  }
}

function downloadMedia(kind) {
  if (!state.url) {
    toast("请先打开一个视频");
    return;
  }
  toast(isDouyin()
    ? "正在抓取抖音原片，好了会直接保存"
    : (kind === "audio" ? "正在准备音频，好了会直接保存" : "正在准备视频，好了会直接保存"), 20000);
  startFileDownload(kind);
  if (kind === "video" && isDouyin()) refreshLocalPlayer();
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
    h("p", { class: "muted", text: "留空则使用服务器默认模型。配置只保存在这台浏览器。" }),
    field("接口地址", "baseUrl", cfg.baseUrl || "", state.health?.baseUrl || "https://…"),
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
    localStorage.setItem(CACHE_KEY, state.ignoreCache ? "1" : "0");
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
    return `<path d="M${fromX} ${fromY + 14} C ${fromX + 30} ${fromY + 14}, ${node.x - 30} ${node.y + 14}, ${node.x} ${node.y + 14}" fill="none" stroke="#d0d5dd" stroke-width="1.4"/>`;
  }).join("");
  const boxes = nodes.map((node) => {
    const w = Math.max(88, node.text.length * 14 + 20);
    return `<rect x="${node.x}" y="${node.y}" rx="8" width="${w}" height="28" fill="${node.depth ? "#fff" : "#111214"}" stroke="#e6e8ee"/><text x="${node.x + 10}" y="${node.y + 18}" font-size="13" fill="${node.depth ? "#1c1d21" : "#fff"}" font-family="sans-serif">${escapeXml(node.text)}</text>`;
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
  abortAll();
  state.view = "collection";
  state.url = "";
  try {
    state.collection = await api(`/api/v1/collections/${encodeURIComponent(id)}`);
  } catch (error) {
    toast(error.message);
    return;
  }
  state.collectionMessages = loadJsonSession(`video2text.collectionChat.${id}`);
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
        h("button", { class: "primary", type: "button", "data-act": "sum-collection", text: "生成合集总览" }),
        h("button", { class: "tool", type: "button", "data-act": "delete-collection", "data-id": item.id, text: "删除合集" }))),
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
      h("button", {
        class: "tool",
        type: "button",
        "data-act": "remove-item",
        "data-url": video.url,
        title: "只从合集移除，不删除本机缓存和下载文件",
        text: "移除",
      }),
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
    sessionStorage.setItem(`video2text.collectionChat.${state.collection.id}`, JSON.stringify(state.collectionMessages));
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
    row("history-delete", "删除", "trash", true),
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
  if (button) button.disabled = true;
  try {
    const data = await api("/api/v1/videos/resolve", {
      method: "POST",
      body: JSON.stringify({ text }),
    });
    const urls = data.urls || [];
    const episodes = data.series?.episodes || [];
    if (episodes.length > 1) {
      state.series = data.series;
      openSeriesPicker(data.series, urls[0] || "", { autoExtract: true });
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
      }, "", { autoExtract: true });
      return;
    }
    if (urls.length === 1) {
      openUrl(urls[0], { refresh: state.ignoreCache });
      return;
    }
    toast("没有识别到视频链接");
  } catch (error) {
    toast(error.message);
  } finally {
    const again = document.querySelector("#url-form button");
    if (again) again.disabled = false;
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
  for (const id of ["series-extract", "series-download", "series-all", "series-none"]) {
    const node = $(id);
    if (node) node.disabled = running;
  }
  const stop = $("series-stop");
  if (stop) stop.hidden = !running;
  document.querySelectorAll(".series-list button, .series-list .ep-check").forEach((el) => {
    el.disabled = running;
  });
}

async function downloadSelected(urls) {
  const list = [...new Set((urls || []).filter(Boolean))];
  if (!list.length) {
    toast("请先选择要下载的视频");
    return;
  }
  if (list.length === 1) {
    toast("正在准备视频，好了会直接保存", 20000);
    startFileDownload("video", list[0]);
    return;
  }
  toast(`正在下载 ${list.length} 个视频，完成后会打包保存`, 30000);
  let archive = null;
  let failed = 0;
  try {
    await sse("/api/v1/videos/download-batch", {
      urls: list,
      kind: "video",
      refresh: false,
      filename: "所选视频",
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
    if (error.name !== "AbortError") toast(error.message);
  }
}

function triggerBrowserDownload(url, filename) {
  const link = h("a", { href: url, download: filename || "" });
  document.body.append(link);
  link.click();
  link.remove();
}

function openSeriesPicker(series, sourceUrl, options = {}) {
  const episodes = Array.isArray(series?.episodes) ? series.episodes : [];
  if (episodes.length < 2) {
    const only = episodes[0]?.url;
    if (only) openUrl(only, { refresh: state.ignoreCache });
    else toast("没有可处理的视频");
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
      h("div", { class: "ep-actions" },
        h("button", { type: "button", class: "text-btn", "data-act": "series-open", "data-url": ep.url, text: "打开" }),
        h("button", { type: "button", class: "text-btn", "data-act": "series-save", "data-url": ep.url, text: "保存" })),
    );
    list.append(row);
  });
  const total = episodes.reduce((sum, ep) => sum + (Number(ep.duration) || 0), 0);
  const dialog = h("div", { class: "dialog series-dialog" },
    h("div", { class: "series-head" },
      h("div", { class: "dialog-head" },
        h("h3", { text: series.title || "选集" }),
        h("button", { class: "icon-btn", type: "button", "data-act": "close-modal", text: "×" })),
      h("p", { class: "muted", text: `${episodes.length} 集${total ? ` · ${fmt(total)}` : ""}。勾选的分集会放进同一个合集并开始提取，完成后自动关闭。` }),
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
        h("button", { type: "button", id: "series-download", class: "ghost", "data-act": "series-download", text: "下载所选视频" }),
        h("button", { type: "button", id: "series-extract", class: "primary", "data-act": "series-extract", text: "提取所选文字" }))));
  openModal(dialog);
  updateSeriesCount();
  list.querySelector(".series-row.on")?.scrollIntoView({ block: "center" });
  if (options.autoExtract) runSeriesJob("extract").catch((error) => toast(error.message));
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
  if (mode === "extract" && urls.length > 1) {
    try {
      const created = await createSeriesCollection({ open: false });
      if (created?.name) toast(`已放入合集「${created.name}」`);
    } catch (error) {
      toast(error.message);
    }
  }
  if (urls.length === 1 && mode === "extract") {
    const url = urls[0];
    closeModal();
    openUrl(url, { refresh: state.ignoreCache });
    return;
  }
  if (urls.length === 1 && mode === "download") {
    toast("正在准备这一集，好了会直接保存", 20000);
    startFileDownload("video", urls[0]);
    return;
  }
  state.picker.running = true;
  paintSeriesRunning();
  setSeriesProgress(0, mode === "download" ? "开始下载…" : "开始提取…");
  const signal = job("batch");
  let archive = null;
  try {
    if (mode === "download") {
      await sse("/api/v1/videos/download-batch", {
        urls,
        kind: "video",
        refresh: !!state.ignoreCache,
        filename: state.picker.series.title || "选集",
      }, (event, data) => {
        if (event === "progress") {
          setSeriesProgress(data.pct, data.message || data.detail || "");
          if (Number.isInteger(data.index)) setEpStatus(data.index, data.detail || "下载中", "run");
        } else if (event === "item") {
          setEpStatus(
            data.index,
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
        if (event === "progress") {
          setSeriesProgress(data.pct, data.message || "");
          if (Number.isInteger(data.index)) setEpStatus(data.index, data.detail || "提取中", "run");
        } else if (event === "item") {
          if (data.status === "done") {
            setEpStatus(data.index, data.count ? `已提取 · ${data.count} 句` : "已提取", "ok");
            remember({
              url: data.url,
              title: data.title,
              author: data.author,
              cover: data.cover,
              duration: data.duration,
            });
          } else {
            setEpStatus(data.index, data.message || "失败", "err");
          }
        }
      }, signal);
      toast("提取完成");
    }
  } catch (error) {
    if (error.name === "AbortError") toast("已停止");
    else toast(error.message);
  } finally {
    const closeAfter = mode === "extract" && urls.length > 1 && state.picker;
    if (state.picker) state.picker.running = false;
    if (closeAfter) closeModal();
    else paintSeriesRunning();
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
    abortAll();
    state.token += 1;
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
  "series-extract"() { return runSeriesJob("extract"); },
  "series-download"() { return runSeriesJob("download"); },
  "series-stop"() { jobs.batch?.abort(); },
  "series-open"(node) {
    if (state.picker?.running) return;
    const url = node.dataset.url;
    if (!url) return;
    closeModal();
    openUrl(url, { refresh: state.ignoreCache });
  },
  "series-save"(node) {
    const url = node.dataset.url;
    if (!url) return;
    if (state.picker?.running) {
      toast("正在批量处理，请先停止或等它完成");
      return;
    }
    toast("正在准备这一集，好了会直接保存", 20000);
    startFileDownload("video", url);
  },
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
    localStorage.setItem(editStorageKey(state.url), text);
    state.editing = false;
    paintTools();
    paintDoc();
    paintMeta();
    paintSuggest();
    toast("总结已保存在本地");
  },
  "cancel-summary"() {
    state.editing = false;
    paintTools();
    paintDoc();
  },
  "reset-summary"() {
    state.summaryEdit = null;
    localStorage.removeItem(editStorageKey(state.url));
    paintDoc();
    paintMeta();
    paintSuggest();
  },
  regenerate() {
    state.summaryEdit = null;
    localStorage.removeItem(editStorageKey(state.url));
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
  "doc-more"(node) { openDocMenu(node); },
  "history-rename"(node) {
    state.selecting = false;
    state.renaming = node.dataset.url || "";
    paintSide();
  },
  "history-pin"(node) {
    const item = loadJson(HIST_KEY, []).find((row) => row.url === node.dataset.url);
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
  "history-delete"(node) {
    const url = node.dataset.url;
    if (!url) return;
    if (!confirm("删除这个视频？本机的转写缓存和下载文件也会一起删除。")) return;
    return forgetVideos([url]);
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
  "history-delete-selected"() {
    const urls = [...state.selected];
    if (!urls.length) return;
    if (!confirm(`删除这 ${urls.length} 个视频？本机的转写缓存和下载文件也会一起删除。`)) return;
    return forgetVideos(urls);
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
  async "delete-collection"(node) {
    if (!confirm("删除这个合集？其中的视频缓存和下载文件也会一起删除。")) return;
    let data = null;
    try {
      data = await api(`/api/v1/collections/${encodeURIComponent(node.dataset.id)}`, { method: "DELETE" });
    } catch (error) {
      toast(`删除合集失败：${error.message}`);
      return;
    }
    // 只有后端真正清掉缓存的地址才从「最近」里移除，仍被其它合集引用的不动。
    const purged = (data?.purgedUrls || []).filter(Boolean);
    if (purged.length) {
      markForgotten(purged);
      removeHistory(purged);
    }
    state.collection = null;
    await refreshCollections();
    actions.home();
  },
  async "remove-item"(node) {
    await api(`/api/v1/collections/${encodeURIComponent(state.collection.id)}/items`, {
      method: "DELETE",
      body: JSON.stringify({ url: node.dataset.url }),
    });
    openCollection(state.collection.id);
  },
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
  if (name !== "export" && name !== "add-collection" && name !== "history-menu" && name !== "doc-more") closePop();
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
