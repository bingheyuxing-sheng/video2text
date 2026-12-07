const state = {
  url: "",
  content: null,
  lines: [],
  summary: "",
  chapters: [],
  busyText: false,
  busySummary: false,
  summaryReady: false,
  summaryTried: false,
  usedAsr: false,
  transcriptPage: 1,
  transcriptView: "original",
  polish: null,
  busyPolish: false,
  polishTried: false,
  originalLines: null,
  busyProofread: false,
  proofreadApplied: false,
  editMode: false,
  highlights: null,
  busyHighlights: false,
  highlightsTried: false,
  chapterShots: {},
  busyShots: false,
  busyDownload: false,
  collections: [],
  currentCollectionId: (() => {
    try {
      return localStorage.getItem("video2text.collection.current") || "";
    } catch {
      return "";
    }
  })(),
  currentCollection: null,
  collectionBusy: false,
  collectionSummaryDraft: "",
  collectionChat: [],
  collectionBusyChat: false,
  chapterPage: 1,
  chapterSummary: null,
  chapterKey: "",
  chapterMode: "timeline",
  chapterTried: false,
  busyChapters: false,
  translation: null,
  translatePage: 1,
  busyTranslate: false,
  chatMessages: [],
  busyChat: false,
  article: "",
  articleReady: false,
  busyArticle: false,
  mindmap: { tree: null, collapsed: new Set(), scale: 1, panX: 0, panY: 0, moved: false },
};

const $ = (id) => document.getElementById(id);
const SVG_NS = "http://www.w3.org/2000/svg";

/* ---------- 模型设置：仅存本机浏览器，不上传服务器 ---------- */
const AI_STORAGE_KEY = "video2text.ai.config";

/* 兼容旧版本存储键：首次加载时把旧配置迁移到新键，避免刷新后丢失 */
function migrateLegacyLocalStorage() {
  try {
    const keys = [];
    for (let i = 0; i < localStorage.length; i += 1) {
      const key = localStorage.key(i);
      if (key) keys.push(key);
    }
    const suffixes = [".ai.config", ".summary.options", ".collection.current"];
    for (const key of keys) {
      if (key.startsWith("video2text.")) continue;
      let target = "";
      for (const suffix of suffixes) {
        if (key.endsWith(suffix)) {
          target = `video2text${suffix}`;
          break;
        }
      }
      if (!target) {
        const marker = ".subtitles.edits.";
        const index = key.indexOf(marker);
        if (index >= 0) target = `video2text.${key.slice(index + 1)}`;
      }
      if (!target) continue;
      const value = localStorage.getItem(key);
      if (value !== null && localStorage.getItem(target) === null) {
        localStorage.setItem(target, value);
      }
      localStorage.removeItem(key);
    }
  } catch {}
}
migrateLegacyLocalStorage();

let serverModelInfo = null;

function getAiConfig() {
  try {
    const raw = localStorage.getItem(AI_STORAGE_KEY);
    if (!raw) return null;
    const cfg = JSON.parse(raw) || {};
    const out = {};
    for (const key of ["baseUrl", "apiKey", "model"]) {
      const value = cfg[key];
      if (typeof value === "string" && value.trim()) out[key] = value.trim();
    }
    return Object.keys(out).length ? out : null;
  } catch {
    return null;
  }
}

function saveAiConfig(cfg) {
  try {
    if (cfg && Object.keys(cfg).length) {
      localStorage.setItem(AI_STORAGE_KEY, JSON.stringify(cfg));
    } else {
      localStorage.removeItem(AI_STORAGE_KEY);
    }
  } catch {}
  updateModelTag();
}

function updateModelTag() {
  const cfg = getAiConfig();
  if (cfg && cfg.model) {
    $("modelTag").textContent = `模型：${cfg.model}（自定义）`;
    return;
  }
  if (cfg) {
    $("modelTag").textContent = "模型：自定义";
    return;
  }
  if (serverModelInfo) {
    const free = serverModelInfo.freeFallback ? "（免费通道）" : "";
    $("modelTag").textContent = `模型：${serverModelInfo.model}${free}`;
  } else {
    $("modelTag").textContent = "服务未就绪";
  }
}

function openSettings() {
  const cfg = getAiConfig() || {};
  $("cfgBase").value = cfg.baseUrl || "";
  $("cfgKey").value = cfg.apiKey || "";
  $("cfgModel").value = cfg.model || "";
  $("settingsMask").classList.remove("hidden");
  $("cfgBase").focus();
}

function closeSettings() {
  $("settingsMask").classList.add("hidden");
}

/* ---------- 总结模板设置：存在浏览器 ---------- */
const SUMMARY_STORAGE_KEY = "video2text.summary.options";
const DEFAULT_SUMMARY_OPTIONS = {
  template: "default",
  language: "auto",
  detailLevel: 2,
  showEmoji: true,
  showTimestamp: true,
  customPrompt: "",
};
const TEMPLATE_LABELS = {
  default: "标准总结",
  brief: "精简要点",
  detailed: "详细笔记",
  academic: "学术摘要",
  xiaohongshu: "小红书笔记",
  script: "口播文案",
  custom: "自定义",
};

function getSummaryOptions() {
  const opts = { ...DEFAULT_SUMMARY_OPTIONS };
  try {
    const raw = localStorage.getItem(SUMMARY_STORAGE_KEY);
    if (raw) {
      const saved = JSON.parse(raw) || {};
      if (TEMPLATE_LABELS[saved.template]) opts.template = saved.template;
      if (["auto", "zh-CN", "zh-TW", "en", "ja", "ko"].includes(saved.language)) {
        opts.language = saved.language;
      }
      const detail = Number(saved.detailLevel);
      if (detail >= 1 && detail <= 3) opts.detailLevel = detail;
      if (typeof saved.showEmoji === "boolean") opts.showEmoji = saved.showEmoji;
      if (typeof saved.showTimestamp === "boolean") opts.showTimestamp = saved.showTimestamp;
      if (typeof saved.customPrompt === "string") opts.customPrompt = saved.customPrompt;
    }
  } catch {}
  return opts;
}

function saveSummaryOptions(opts) {
  try {
    localStorage.setItem(SUMMARY_STORAGE_KEY, JSON.stringify(opts));
  } catch {}
}

function syncSummaryControls() {
  const opts = getSummaryOptions();
  $("sumTemplate").value = opts.template;
  $("sumLang").value = opts.language;
  $("sumDetail").value = String(opts.detailLevel);
  $("sumEmoji").checked = opts.showEmoji;
  $("sumTs").checked = opts.showTimestamp;
  $("sumCustomPrompt").value = opts.customPrompt || "";
}

function readSummaryControls() {
  const opts = {
    template: $("sumTemplate").value,
    language: $("sumLang").value,
    detailLevel: Number($("sumDetail").value) || 2,
    showEmoji: $("sumEmoji").checked,
    showTimestamp: $("sumTs").checked,
    customPrompt: $("sumCustomPrompt").value.trim(),
  };
  saveSummaryOptions(opts);
  return opts;
}

/* ---------- 基础工具 ---------- */
function fmtTime(sec) {
  sec = Math.max(0, Math.floor(sec || 0));
  const m = String(Math.floor(sec / 60)).padStart(2, "0");
  const s = String(sec % 60).padStart(2, "0");
  return `${m}:${s}`;
}

function shotKey(ts) {
  return Number(ts || 0).toFixed(2);
}

function srtTime(sec) {
  sec = Math.max(0, sec || 0);
  const h = String(Math.floor(sec / 3600)).padStart(2, "0");
  const m = String(Math.floor((sec % 3600) / 60)).padStart(2, "0");
  const s = String(Math.floor(sec % 60)).padStart(2, "0");
  const ms = String(Math.round((sec - Math.floor(sec)) * 1000)).padStart(3, "0");
  return `${h}:${m}:${s},${ms}`;
}

function escapeHtml(str) {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function inline(text) {
  let out = escapeHtml(text);
  out = out.replace(/`([^`]+)`/g, "<code>$1</code>");
  out = out.replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");
  out = out.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>');
  out = out.replace(/\[(\d{1,2}:\d{2})\]/g, (_, t) => {
    const [m, s] = t.split(":").map(Number);
    return `<span class="ts" data-t="${m * 60 + s}">${t}</span>`;
  });
  return out;
}

function renderMarkdown(md) {
  const lines = String(md || "").replace(/\r/g, "").split("\n");
  const html = [];
  let list = null;
  const closeList = () => { if (list) { html.push(`</${list}>`); list = null; } };
  for (const raw of lines) {
    const line = raw.trimEnd();
    if (!line.trim()) { closeList(); continue; }
    const h = line.match(/^(#{1,4})\s+(.*)$/);
    if (h) {
      closeList();
      const level = Math.min(4, h[1].length);
      html.push(`<h${level}>${inline(h[2])}</h${level}>`);
      continue;
    }
    if (/^\s*[-*]\s+/.test(line)) {
      if (list !== "ul") { closeList(); html.push("<ul>"); list = "ul"; }
      const indent = line.match(/^\s*/)[0].length;
      html.push(`<li style="margin-left:${indent > 0 ? 18 : 0}px">${inline(line.replace(/^\s*[-*]\s+/, ""))}</li>`);
      continue;
    }
    const ol = line.match(/^\s*\d+\.\s+(.*)$/);
    if (ol) {
      if (list !== "ol") { closeList(); html.push("<ol>"); list = "ol"; }
      html.push(`<li>${inline(ol[1])}</li>`);
      continue;
    }
    if (line.startsWith(">")) {
      closeList();
      html.push(`<blockquote>${inline(line.replace(/^>\s?/, ""))}</blockquote>`);
      continue;
    }
    closeList();
    html.push(`<p>${inline(line)}</p>`);
  }
  closeList();
  return html.join("");
}

function showError(msg) {
  const box = $("errorBox");
  box.textContent = msg;
  box.classList.remove("hidden");
}
function clearError() { $("errorBox").classList.add("hidden"); }

function setStage(text) {
  $("stageText").textContent = text;
  $("stage").classList.remove("done");
}
function hideStage() { $("stage").classList.add("done"); }

function getBvid(url) {
  const m = String(url || "").match(/(BV[0-9A-Za-z]{10})/);
  return m ? m[1] : "";
}

function playerSrc(seek) {
  const c = state.content || {};
  const t = seek ? `&t=${seek}` : "";
  if (c.platform === "bilibili") {
    const bvid = getBvid(c.url) || c.videoId;
    const page = (c.url.match(/[?&]p=(\d+)/) || [])[1] || 1;
    return `https://player.bilibili.com/player.html?bvid=${bvid}&page=${page}&high_quality=1&danmaku=0&autoplay=0${t}`;
  }
  return "";
}

function renderPlayer() {
  const c = state.content || {};
  const src = playerSrc(0);
  const box = $("player");
  if (src) box.innerHTML = `<iframe src="${src}" allowfullscreen allow="autoplay; fullscreen"></iframe>`;
  else if (c.cover) box.innerHTML = `<img src="${c.cover}" style="width:100%;height:100%;object-fit:cover" alt="">`;
  else box.innerHTML = "";
}

function seekTo(sec) {
  sec = Math.max(0, Math.floor(sec));
  const c = state.content || {};
  const src = playerSrc(sec);
  if (src) $("player").innerHTML = `<iframe src="${src}" allowfullscreen allow="autoplay; fullscreen"></iframe>`;
  else if (c.url) {
    const sep = c.url.includes("?") ? "&" : "?";
    window.open(`${c.url}${sep}t=${sec}`, "_blank");
  }
}

function renderMeta(content) {
  state.content = content;
  $("workspace").classList.remove("hidden");
  $("videoTitle").textContent = content.title || "未命名视频";
  $("videoAuthor").textContent = content.author || "未知作者";
  $("videoDuration").textContent = content.duration ? fmtTime(content.duration) : "—";
  $("videoPlatform").textContent = content.platform || "—";
  $("subSource").textContent = content.subtitleSource || "—";
  renderPlayer();
  if (state.currentCollection) $("collectionAddCurrent").disabled = false;

  // 平台自带的原生章节随元信息一起下发，先渲染出来
  const native = content.chapters || [];
  if (native.length && !state.chapters.length) {
    state.chapters = native.map((ch) => ({
      start: Number(ch.start) || 0,
      end: Number(ch.end) || 0,
      title: ch.title || "",
      summary: "",
    }));
    state.chapterPage = 1;
    renderChapters();
  }
}

function renderStats() {
  const chars = state.lines.reduce((n, s) => n + (s.text || "").length, 0);
  $("subCount").textContent = `${state.lines.length} 句 / ${chars.toLocaleString()} 字`;
  $("transcriptStats").textContent = state.lines.length
    ? `${state.lines.length} 句 · ${chars.toLocaleString()} 字 · ${
        state.editMode ? "编辑模式：点击文字直接修改，失焦自动保存" : "点击任意句子可跳转播放"
      }`
    : "等待提取…";
}

const PAGE_SIZE = 10;

function pageItems(totalPages, current) {
  if (totalPages <= 7) {
    return Array.from({ length: totalPages }, (_, i) => i + 1);
  }
  const items = [1];
  const start = Math.max(2, current - 1);
  const end = Math.min(totalPages - 1, current + 1);
  if (start > 2) items.push("…");
  for (let i = start; i <= end; i++) items.push(i);
  if (end < totalPages - 1) items.push("…");
  items.push(totalPages);
  return items;
}

function renderPager(el, total, page, onPage) {
  const totalPages = Math.max(1, Math.ceil(total / PAGE_SIZE));
  const info = `<span class="pager-info">共 ${total} 条 · 每页 ${PAGE_SIZE} 条</span>`;
  if (totalPages <= 1) {
    el.innerHTML = info;
    el.onclick = null;
    return;
  }
  const nav =
    `<button data-page="${page - 1}" ${page <= 1 ? "disabled" : ""}>上一页</button>` +
    pageItems(totalPages, page)
      .map((p) =>
        p === "…"
          ? `<span class="ellipsis">…</span>`
          : `<button data-page="${p}" class="${p === page ? "active" : ""}">${p}</button>`
      )
      .join("") +
    `<button data-page="${page + 1}" ${page >= totalPages ? "disabled" : ""}>下一页</button>`;
  el.innerHTML = `${info}<span style="flex-basis:100%;height:0"></span>${nav}`;
  el.onclick = (e) => {
    const btn = e.target.closest("button[data-page]");
    if (!btn || btn.disabled) return;
    onPage(Number(btn.dataset.page));
  };
}

function syncTranscriptTabs() {
  document.querySelectorAll("#transcriptView .seg").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.view === state.transcriptView);
  });
  $("polishRegen").classList.toggle(
    "hidden",
    state.transcriptView !== "polished" || !state.polish
  );
}

function renderTranscript() {
  if (state.transcriptView === "polished") renderPolishedTranscript();
  else renderOriginalTranscript();
}

function renderOriginalTranscript() {
  const list = $("transcriptList");
  const pager = $("transcriptPager");
  if (!state.lines.length) {
    list.innerHTML = "";
    pager.innerHTML = "";
    $("transcriptEmpty").classList.remove("hidden");
    renderStats();
    return;
  }
  $("transcriptEmpty").classList.add("hidden");
  const keyword = ($("subSearch").value || "").trim().toLowerCase();
  const indexed = state.lines.map((line, index) => ({ ...line, index }));
  const rows = indexed.filter((s) => !keyword || (s.text || "").toLowerCase().includes(keyword));
  const totalPages = Math.max(1, Math.ceil(rows.length / PAGE_SIZE));
  state.transcriptPage = Math.min(Math.max(1, state.transcriptPage), totalPages);
  const start = (state.transcriptPage - 1) * PAGE_SIZE;
  list.innerHTML = rows
    .slice(start, start + PAGE_SIZE)
    .map(
      (s) =>
        `<div class="sub-row${state.editMode ? " editing" : ""}" data-t="${s.start}"><span class="st">${fmtTime(s.start)}</span><span class="sx"${state.editMode ? ` contenteditable="true" spellcheck="false" data-index="${s.index}"` : ""}>${escapeHtml(s.text)}</span></div>`
    )
    .join("");
  renderPager(pager, rows.length, state.transcriptPage, (p) => {
    state.transcriptPage = p;
    renderTranscript();
    $("panel-transcript").scrollTop = 0;
  });
  renderStats();
}

function renderPolishedTranscript() {
  const list = $("transcriptList");
  const pager = $("transcriptPager");
  const paragraphs = (state.polish && state.polish.paragraphs) || [];
  $("transcriptEmpty").classList.add("hidden");
  $("polishRegen").classList.remove("hidden");
  if (!paragraphs.length) {
    list.innerHTML = state.busyPolish
      ? '<div class="empty">正在生成 AI 润色…</div>'
      : '<div class="empty">还没有润色结果，点击「AI 润色」生成</div>';
    pager.innerHTML = "";
    $("transcriptStats").textContent = state.busyPolish ? "正在润色文字稿…" : "还没有润色结果";
    return;
  }
  const keyword = ($("subSearch").value || "").trim().toLowerCase();
  const rows = paragraphs.filter((p) =>
    !keyword || `${p.text || ""} ${p.polished || ""}`.toLowerCase().includes(keyword)
  );
  const totalPages = Math.max(1, Math.ceil(rows.length / PAGE_SIZE));
  state.transcriptPage = Math.min(Math.max(1, state.transcriptPage), totalPages);
  const start = (state.transcriptPage - 1) * PAGE_SIZE;
  list.innerHTML = rows
    .slice(start, start + PAGE_SIZE)
    .map(
      (p) =>
        `<div class="sub-row polished-row" data-t="${p.start}"><span class="st">${fmtTime(p.start)}</span><span class="sx">${escapeHtml(p.polished || p.text)}</span></div>`
    )
    .join("");
  const chars = paragraphs.reduce((n, p) => n + (p.polished || p.text || "").length, 0);
  $("subCount").textContent = `${paragraphs.length} 段 / ${chars.toLocaleString()} 字`;
  $("transcriptStats").textContent = `${paragraphs.length} 段 · ${chars.toLocaleString()} 字 · AI 润色`;
  renderPager(pager, rows.length, state.transcriptPage, (p) => {
    state.transcriptPage = p;
    renderTranscript();
    $("panel-transcript").scrollTop = 0;
  });
}

function subtitleEditKey() {
  return state.url ? `video2text.subtitles.edits.${state.url}` : "";
}

function saveSubtitleEdits() {
  const key = subtitleEditKey();
  if (!key || !state.lines.length) return;
  try {
    localStorage.setItem(key, JSON.stringify(state.lines.map((line) => line.text)));
  } catch {}
}

function applySavedEdits() {
  const key = subtitleEditKey();
  if (!key || !state.lines.length) return;
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return;
    const texts = JSON.parse(raw);
    if (!Array.isArray(texts) || texts.length !== state.lines.length) return;
    texts.forEach((text, index) => {
      if (typeof text === "string" && text.trim()) state.lines[index].text = text;
    });
  } catch {}
}

function updateEditToggle() {
  $("editToggle").textContent = state.editMode ? "退出编辑" : "编辑字幕";
  $("editToggle").classList.toggle("active", state.editMode);
}

function toggleEditMode() {
  state.editMode = !state.editMode;
  if (state.editMode) {
    state.transcriptView = "original";
    syncTranscriptTabs();
  } else {
    saveSubtitleEdits();
  }
  updateEditToggle();
  renderTranscript();
}

function renderChapters() {
  const box = $("chapterList");
  const pager = $("chapterPager");
  $("chapterCount").textContent = state.chapters.length || "";
  const overview = state.chapterSummary && state.chapterSummary.summary;
  $("chapterOverview").textContent = overview || "";
  $("chapterOverview").classList.toggle("hidden", !overview);
  $("chapterStats").textContent = state.chapters.length
    ? `${state.chapterMode === "thematic" ? "主题章节" : "时间线章节"} · ${state.chapters.length} 章`
    : "暂无章节";
  if (!state.chapters.length) {
    box.innerHTML = "";
    pager.innerHTML = "";
    $("chapterEmpty").classList.remove("hidden");
    return;
  }
  $("chapterEmpty").classList.add("hidden");
  $("chapterShots").textContent = Object.keys(state.chapterShots).length
    ? "重新截图"
    : "生成截图";
  const totalPages = Math.max(1, Math.ceil(state.chapters.length / PAGE_SIZE));
  state.chapterPage = Math.min(Math.max(1, state.chapterPage), totalPages);
  const start = (state.chapterPage - 1) * PAGE_SIZE;
  box.innerHTML = state.chapters
    .slice(start, start + PAGE_SIZE)
    .map((ch, i) => {
      const no = start + i + 1;
      const shot = state.chapterShots[shotKey(ch.start)];
      return `<div class="chapter" data-t="${ch.start}">
           <span class="time">${fmtTime(ch.start)}</span>
           <div class="chapter-main"><div class="ctitle">${no}. ${escapeHtml(ch.title || "未命名章节")}</div>
           ${ch.summary ? `<div class="cdesc">${escapeHtml(ch.summary)}</div>` : ""}</div>
           ${shot ? `<img class="chapter-shot" src="${shot}" loading="lazy" alt="章节截图" />` : ""}
         </div>`;
    })
    .join("");
  renderPager(pager, state.chapters.length, state.chapterPage, (p) => {
    state.chapterPage = p;
    renderChapters();
    $("panel-chapters").scrollTop = 0;
  });
}

let renderScheduled = false;
function scheduleSummaryRender() {
  if (renderScheduled) return;
  renderScheduled = true;
  requestAnimationFrame(() => {
    renderScheduled = false;
    $("summaryBody").innerHTML = renderMarkdown(state.summary);
    $("summaryEmpty").classList.toggle("hidden", !!state.summary);
  });
}

/* ---------- 双语字幕 ---------- */
function translatedCount(lines) {
  return (lines || []).filter((line) => String(line.translation || "").trim()).length;
}

function translationComplete(data) {
  return !!(
    data &&
    Array.isArray(data.lines) &&
    data.lines.length &&
    translatedCount(data.lines) === data.lines.length
  );
}

function renderTranslate() {
  const list = $("translateList");
  const pager = $("translatePager");
  const data = state.translation;
  const lines = data && Array.isArray(data.lines) ? data.lines : [];
  const total = state.lines.length || lines.length;
  const done = translatedCount(lines);
  $("translateBtn").textContent = !lines.length
    ? "翻译字幕"
    : done < total
      ? "继续翻译"
      : "重新翻译";
  $("translateList").classList.toggle("only-translation", $("translateOnly").checked);
  if (!lines.length) {
    list.innerHTML = "";
    pager.innerHTML = "";
    $("translateEmpty").classList.remove("hidden");
    return;
  }
  $("translateEmpty").classList.add("hidden");
  const totalPages = Math.max(1, Math.ceil(lines.length / PAGE_SIZE));
  state.translatePage = Math.min(Math.max(1, state.translatePage), totalPages);
  const start = (state.translatePage - 1) * PAGE_SIZE;
  list.innerHTML = lines
    .slice(start, start + PAGE_SIZE)
    .map(
      (line) => `<div class="sub-row" data-t="${line.start}">
        <span class="st">${fmtTime(line.start)}</span>
        <span class="sx"><span class="so">${escapeHtml(line.text || "")}</span><span class="tr">${escapeHtml(line.translation || "（未翻译）")}</span></span>
      </div>`
    )
    .join("");
  renderPager(pager, lines.length, state.translatePage, (p) => {
    state.translatePage = p;
    renderTranslate();
    $("panel-translate").scrollTop = 0;
  });
}

/* ---------- AI 对话 ---------- */
let chatRenderScheduled = false;
function scheduleChatRender() {
  if (chatRenderScheduled) return;
  chatRenderScheduled = true;
  requestAnimationFrame(() => {
    chatRenderScheduled = false;
    renderChat();
  });
}

function renderChat() {
  const box = $("chatList");
  if (!state.chatMessages.length) {
    box.innerHTML = '<div class="chat-hint" id="chatHint">可以问：这个视频讲了什么？核心结论有哪些？某个概念是什么意思？</div>';
    return;
  }
  box.innerHTML = state.chatMessages
    .map((m) => {
      if (m.role === "user") {
        return `<div class="msg user"><div class="bubble">${escapeHtml(m.content).replace(/\n/g, "<br>")}</div></div>`;
      }
      const text = m.content || (state.busyChat ? "…" : "");
      return `<div class="msg assistant"><div class="bubble">${renderMarkdown(text)}</div></div>`;
    })
    .join("");
  box.scrollTop = box.scrollHeight;
}

function scrollChat() {
  const box = $("chatList");
  box.scrollTop = box.scrollHeight;
}

/* ---------- 文章 ---------- */
let articleRenderScheduled = false;
function scheduleArticleRender() {
  if (articleRenderScheduled) return;
  articleRenderScheduled = true;
  requestAnimationFrame(() => {
    articleRenderScheduled = false;
    $("articleBody").innerHTML = renderMarkdown(state.article);
    $("articleEmpty").classList.toggle("hidden", !!state.article);
  });
}

/* ---------- 思维导图 ---------- */
function stripInline(text) {
  return String(text || "")
    .replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, "$1")
    .replace(/[*_`>#]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function buildMindmapTree(md, title) {
  const root = { label: title || "视频", children: [] };
  let top = null;
  let sub = null;
  const add = (label, parent) => {
    label = stripInline(label);
    if (!label) return;
    if (label.length > 64) label = label.slice(0, 62) + "…";
    parent.children.push({ label, children: [] });
  };
  for (const raw of String(md || "").split("\n")) {
    const line = raw.trim();
    if (!line) continue;
    let m = line.match(/^(#{1,4})\s+(.*)$/);
    if (m) {
      const level = m[1].length;
      const label = stripInline(m[2]);
      if (level <= 2) {
        top = { label: label || "要点", children: [] };
        root.children.push(top);
        sub = null;
      } else {
        if (!top) {
          top = { label: "概览", children: [] };
          root.children.push(top);
        }
        sub = { label: label || "要点", children: [] };
        top.children.push(sub);
      }
      continue;
    }
    m = line.match(/^\s*[-*]\s+(.*)$/) || line.match(/^\s*\d+\.\s+(.*)$/);
    if (m) {
      add(m[1], sub || top || root);
      continue;
    }
    if (line.startsWith(">")) {
      add(line.replace(/^>\s?/, ""), sub || top || root);
    }
  }

  // 单一「摘要/总结」标题时，把下一级内容提升为一级分支
  if (root.children.length === 1) {
    const only = root.children[0];
    if (/^(摘要|总结|summary|概述|核心观点)$/i.test(only.label) && only.children.length) {
      root.children = only.children;
    }
  }
  if (!root.children.length) {
    const sentences = stripInline(md)
      .split(/(?<=[。！？.!?])\s*/)
      .filter((s) => s.length > 6)
      .slice(0, 5);
    sentences.forEach((s) => root.children.push({ label: s, children: [] }));
  }

  let id = 0;
  const limit = (node, depth) => {
    node.id = `mm-${id++}`;
    node.depth = depth;
    node.children = node.children.slice(0, 8);
    if (depth >= 2) node.children = [];
    node.children.forEach((child) => limit(child, depth + 1));
  };
  limit(root, 0);
  return root;
}

function layoutMindmap(root) {
  const COL_W = 236;
  const ROW_H = 54;
  const NODE_W = 190;
  const PAD = 34;
  let cursor = PAD;
  let maxDepth = 0;
  const nodes = [];
  const links = [];

  const walk = (node, depth) => {
    maxDepth = Math.max(maxDepth, depth);
    const children = state.mindmap.collapsed.has(node.id) ? [] : node.children;
    if (!children.length) {
      node.y = cursor;
      cursor += ROW_H;
    } else {
      children.forEach((child) => walk(child, depth + 1));
      node.y = (children[0].y + children[children.length - 1].y) / 2;
    }
    node.x = PAD + depth * COL_W;
    nodes.push(node);
    children.forEach((child) => links.push({ from: node, to: child }));
  };
  walk(root, 0);
  return {
    nodes,
    links,
    width: PAD * 2 + (maxDepth + 1) * COL_W,
    height: Math.max(420, cursor + PAD),
  };
}

function wrapLabel(label) {
  const chars = [...label];
  const lines = [];
  let current = "";
  for (const ch of chars) {
    current += ch;
    if (current.length >= 15) {
      lines.push(current);
      current = "";
      if (lines.length === 2) break;
    }
  }
  if (current && lines.length < 2) lines.push(current);
  if (lines.length === 0) lines.push(label);
  const joined = lines.join("");
  if (joined.length < chars.length) lines[lines.length - 1] += "…";
  return lines.slice(0, 2);
}

function drawMindmap() {
  const svg = $("mindmapSvg");
  if (!state.mindmap.tree) {
    svg.innerHTML = "";
    return;
  }
  const { nodes, links, width, height } = layoutMindmap(state.mindmap.tree);
  svg.setAttribute("width", width);
  svg.setAttribute("height", height);
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  const g = document.createElementNS(SVG_NS, "g");
  g.setAttribute("id", "mindmapViewport");
  g.setAttribute(
    "transform",
    `translate(${state.mindmap.panX} ${state.mindmap.panY}) scale(${state.mindmap.scale})`
  );

  for (const link of links) {
    const x1 = link.from.x + 190;
    const y1 = link.from.y + 22;
    const x2 = link.to.x;
    const y2 = link.to.y + 22;
    const mid = (x1 + x2) / 2;
    const path = document.createElementNS(SVG_NS, "path");
    path.setAttribute("d", `M ${x1} ${y1} C ${mid} ${y1}, ${mid} ${y2}, ${x2} ${y2}`);
    path.setAttribute("fill", "none");
    path.setAttribute("stroke", "#dcdcdc");
    path.setAttribute("stroke-width", "1.4");
    g.appendChild(path);
  }

  for (const node of nodes) {
    const group = document.createElementNS(SVG_NS, "g");
    group.setAttribute("class", "mm-node");
    group.style.cursor = "pointer";
    const isRoot = node === state.mindmap.tree;
    const rect = document.createElementNS(SVG_NS, "rect");
    rect.setAttribute("x", node.x);
    rect.setAttribute("y", node.y);
    rect.setAttribute("width", "190");
    rect.setAttribute("height", "44");
    rect.setAttribute("rx", "8");
    rect.setAttribute("fill", isRoot ? "#0d0d0d" : node.depth === 1 ? "#f5f5f5" : "#ffffff");
    rect.setAttribute("stroke", isRoot ? "#0d0d0d" : "#e5e5e5");
    group.appendChild(rect);

    const lines = wrapLabel(node.label);
    const text = document.createElementNS(SVG_NS, "text");
    text.setAttribute("x", node.x + 12);
    text.setAttribute("y", node.y + (lines.length === 1 ? 27 : 18));
    text.setAttribute("font-family", 'Inter, "PingFang SC", "Microsoft YaHei", sans-serif');
    text.setAttribute("font-size", "12.5");
    text.setAttribute("fill", isRoot ? "#ffffff" : "#202020");
    lines.forEach((line, i) => {
      const tspan = document.createElementNS(SVG_NS, "tspan");
      tspan.setAttribute("x", node.x + 12);
      tspan.setAttribute("dy", i === 0 ? 0 : 16);
      tspan.textContent = line;
      text.appendChild(tspan);
    });
    group.appendChild(text);

    if (!state.mindmap.collapsed.has(node.id) && node.children.length) {
      const badge = document.createElementNS(SVG_NS, "text");
      badge.setAttribute("x", node.x + 176);
      badge.setAttribute("y", node.y + 27);
      badge.setAttribute("text-anchor", "end");
      badge.setAttribute("font-size", "10");
      badge.setAttribute("fill", isRoot ? "#bbbbbb" : "#aaaaaa");
      badge.textContent = `${node.children.length}`;
      group.appendChild(badge);
    }

    group.addEventListener("click", (e) => {
      e.stopPropagation();
      if (state.mindmap.moved) return;
      const ts = node.label.match(/\[(\d{1,2}):(\d{2})\]/);
      if (ts) {
        seekTo(Number(ts[1]) * 60 + Number(ts[2]));
        return;
      }
      if (node.children.length) {
        if (state.mindmap.collapsed.has(node.id)) state.mindmap.collapsed.delete(node.id);
        else state.mindmap.collapsed.add(node.id);
        drawMindmap();
      }
    });
    g.appendChild(group);
  }

  svg.innerHTML = "";
  svg.appendChild(g);
  const visible = nodes.length;
  $("mindmapStats").textContent = state.mindmap.tree
    ? `${visible} 个节点 · 点击有子节点的节点可折叠，点击时间点可跳转`
    : "由 AI 总结自动生成";
}

function renderMindmap(force = false) {
  if (!state.summary) {
    state.mindmap.tree = null;
    $("mindmapSvg").innerHTML = "";
    $("mindmapEmpty").classList.remove("hidden");
    $("mindmapStats").textContent = "先生成 AI 总结";
    return;
  }
  $("mindmapEmpty").classList.add("hidden");
  const rebuild = !state.mindmap.tree || force;
  if (rebuild) {
    state.mindmap.tree = buildMindmapTree(state.summary, (state.content || {}).title || "视频");
    state.mindmap.collapsed = new Set();
    state.mindmap.scale = 1;
    state.mindmap.panX = 0;
    state.mindmap.panY = 0;
  }
  drawMindmap();
  if (rebuild) requestAnimationFrame(centerMindmap);
}

function centerMindmap() {
  const wrap = $("mindmapWrap");
  if (!state.mindmap.tree || !wrap) return;
  const rootY = Number(state.mindmap.tree.y) || 0;
  wrap.scrollTop = Math.max(0, rootY + 22 - wrap.clientHeight / 2);
}

function applyMindmapTransform() {
  const viewport = $("mindmapSvg").querySelector("#mindmapViewport");
  if (viewport) {
    viewport.setAttribute(
      "transform",
      `translate(${state.mindmap.panX} ${state.mindmap.panY}) scale(${state.mindmap.scale})`
    );
  }
}

function zoomMindmap(delta) {
  state.mindmap.scale = Math.min(2.4, Math.max(0.45, state.mindmap.scale + delta));
  applyMindmapTransform();
}

function exportMindmap() {
  if (!state.mindmap.tree) {
    showError("请先生成 AI 总结");
    return;
  }
  const svg = $("mindmapSvg").cloneNode(true);
  svg.setAttribute("xmlns", SVG_NS);
  const width = svg.getAttribute("width") || "800";
  const height = svg.getAttribute("height") || "600";
  const bg = document.createElementNS(SVG_NS, "rect");
  bg.setAttribute("width", "100%");
  bg.setAttribute("height", "100%");
  bg.setAttribute("fill", "#ffffff");
  svg.insertBefore(bg, svg.firstChild);
  const xml = new XMLSerializer().serializeToString(svg);
  download(
    `${safeName()}-mindmap.svg`,
    `<?xml version="1.0" encoding="UTF-8"?>\n${xml}`,
    "image/svg+xml;charset=utf-8"
  );
}

/* ---------- SSE ---------- */
function parseSSEBlock(block) {
  const lines = block.split("\n");
  let event = "message";
  const dataLines = [];
  for (const line of lines) {
    if (line.startsWith("event:")) event = line.slice(6).trim();
    else if (line.startsWith("data:")) dataLines.push(line.slice(5).trim());
  }
  if (!dataLines.length) return null;
  try { return { event, data: JSON.parse(dataLines.join("\n")) }; } catch { return null; }
}

async function streamSSE(endpoint, body, onEvent) {
  const resp = await fetch(endpoint, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!resp.ok) {
    let msg = `请求失败 HTTP ${resp.status}`;
    try {
      const err = await resp.json();
      if (err && err.error) msg = err.error;
    } catch {}
    throw new Error(msg);
  }
  if (!resp.body) throw new Error("浏览器不支持流式响应");
  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  while (true) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let idx;
    while ((idx = buffer.indexOf("\n\n")) >= 0) {
      const msg = parseSSEBlock(buffer.slice(0, idx));
      buffer = buffer.slice(idx + 2);
      if (msg) onEvent(msg.event, msg.data);
    }
  }
}

/* ---------- 顶栏进度 ---------- */
let progressValue = 0;
let progressCreep = null;
let progressHideTimer = null;

function resetProgress() {
  clearInterval(progressCreep);
  clearTimeout(progressHideTimer);
  progressCreep = null;
  progressValue = 0;
  $("progress").classList.remove("hidden");
  $("progressBar").style.width = "0%";
  $("progressPct").textContent = "0%";
  $("progressEta").textContent = "";
  $("progressLabel").textContent = "正在连接…";
}

function fmtEta(seconds) {
  const sec = Math.max(0, Math.round(seconds));
  const h = Math.floor(sec / 3600);
  const m = String(Math.floor((sec % 3600) / 60)).padStart(2, "0");
  const s = String(sec % 60).padStart(2, "0");
  return h > 0 ? `${h}:${m}:${s}` : `${m}:${s}`;
}

function setProgress(value, label, eta) {
  progressValue = Math.max(progressValue, Math.min(100, value));
  $("progressBar").style.width = `${progressValue}%`;
  $("progressPct").textContent = `${Math.round(progressValue)}%`;
  if (label) $("progressLabel").textContent = label;
  if (eta !== undefined) {
    if (eta === null || Number.isNaN(Number(eta))) {
      $("progressEta").textContent = "";
    } else {
      const seconds = Number(eta);
      $("progressEta").textContent =
        seconds <= 3 ? "即将完成" : `预计还需 ${fmtEta(seconds)}`;
    }
  }
}

/** 没有新事件时缓慢推进，避免长耗时阶段看起来卡住 */
function creepProgress(cap) {
  clearInterval(progressCreep);
  progressCreep = setInterval(() => {
    if (progressValue >= cap) {
      clearInterval(progressCreep);
      progressCreep = null;
      return;
    }
    setProgress(progressValue + Math.max(0.3, (cap - progressValue) * 0.03));
  }, 600);
}

function finishProgress() {
  clearInterval(progressCreep);
  progressCreep = null;
  setProgress(100, "提取完成", null);
  progressHideTimer = setTimeout(() => $("progress").classList.add("hidden"), 1600);
}

function failProgress(message) {
  clearInterval(progressCreep);
  clearTimeout(progressHideTimer);
  progressCreep = null;
  $("progressLabel").textContent = message || "提取失败";
  $("progress").classList.add("hidden");
}

/* ---------- 提取文字稿 ---------- */
function resetFeatureState() {
  state.summary = "";
  state.summaryReady = false;
  state.summaryTried = false;
  state.transcriptView = "original";
  state.polish = null;
  state.busyPolish = false;
  state.polishTried = false;
  state.originalLines = null;
  state.busyProofread = false;
  state.proofreadApplied = false;
  state.editMode = false;
  state.highlights = null;
  state.busyHighlights = false;
  state.highlightsTried = false;
  state.chapterShots = {};
  state.busyShots = false;
  state.busyDownload = false;
  state.chapters = [];
  state.chapterSummary = null;
  state.chapterKey = "";
  state.chapterTried = false;
  state.chapterMode = "timeline";
  state.chapterPage = 1;
  state.translation = null;
  state.translatePage = 1;
  state.chatMessages = [];
  state.article = "";
  state.articleReady = false;
  state.mindmap = {
    tree: null,
    collapsed: new Set(),
    scale: 1,
    panX: 0,
    panY: 0,
    moved: false,
  };
  $("summaryBody").innerHTML = "";
  $("summaryEmpty").classList.remove("hidden");
  $("summaryStats").textContent = "切换到本页时自动生成";
  $("polishRegen").classList.add("hidden");
  $("proofreadBtn").textContent = "AI 校对";
  $("proofreadRestore").classList.add("hidden");
  $("editToggle").textContent = "编辑字幕";
  $("editToggle").classList.remove("active");
  document.querySelectorAll("#transcriptView .seg").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.view === "original");
  });
  $("highlightList").innerHTML = "";
  $("highlightEmpty").classList.remove("hidden");
  $("highlightStats").textContent = "从字幕中挑选高光片段";
  $("highlightRegen").textContent = "生成高光";
  $("chapterShots").textContent = "生成截图";
  $("downloadProgress").classList.add("hidden");
  $("downloadBar").style.width = "0%";
  $("downloadLabel").textContent = "准备中…";
  $("downloadVideoBtn").disabled = false;
  $("downloadAudioBtn").disabled = false;
  $("chapterList").innerHTML = "";
  $("chapterPager").innerHTML = "";
  $("chapterCount").textContent = "";
  $("chapterOverview").classList.add("hidden");
  $("chapterEmpty").classList.remove("hidden");
  $("chapterStats").textContent = "时间线章节";
  $("chapterTimeline").classList.add("active");
  $("chapterThematic").classList.remove("active");
  $("focusWrap").classList.add("hidden");
  $("chapterFocus").value = "";
  $("translateList").innerHTML = "";
  $("translatePager").innerHTML = "";
  $("translateEmpty").classList.remove("hidden");
  $("translateStats").textContent = "选择目标语言后翻译字幕";
  $("translateProgress").classList.add("hidden");
  $("chatList").innerHTML = '<div class="chat-hint" id="chatHint">可以问：这个视频讲了什么？核心结论有哪些？某个概念是什么意思？</div>';
  $("chatInput").value = "";
  $("articleBody").innerHTML = "";
  $("articleEmpty").classList.remove("hidden");
  $("articleStats").textContent = "把视频字幕改写成一篇可读文章";
  $("articleRegen").textContent = "生成文章";
  $("mindmapSvg").innerHTML = "";
  $("mindmapEmpty").classList.remove("hidden");
  $("mindmapStats").textContent = "由 AI 总结自动生成";
}

async function extractText(url) {
  if (state.busyText) return;
  clearError();
  state.url = url;
  state.lines = [];
  state.content = null;
  state.usedAsr = false;
  state.transcriptPage = 1;
  resetFeatureState();
  $("transcriptList").innerHTML = "";
  $("transcriptPager").innerHTML = "";
  $("workspace").classList.add("hidden");
  $("transcriptEmpty").classList.add("hidden");
  setStage("正在连接…");
  resetProgress();
  state.busyText = true;
  $("goBtn").disabled = true;
  const started = performance.now();

  try {
    await streamSSE(
      "/api/transcript",
      { url, refresh: $("refreshChk").checked },
      (event, data) => {
      if (event === "meta") {
        renderMeta(data.content);
        setStage("已解析视频，正在整理文字…");
        setProgress(55, "已解析视频，正在整理文字…", null);
      } else if (event === "stage") {
        setStage(data.message || "");
        if (data.stage === "resolve") {
          setProgress(12, "正在解析视频信息…", null);
          creepProgress(35);
        } else if (data.stage === "asr") {
          setProgress(40, data.message || "正在提取语音…", null);
          creepProgress(42);
        } else {
          setProgress(progressValue + 5, data.message || "");
        }
      } else if (event === "progress") {
        clearInterval(progressCreep);
        progressCreep = null;
        setProgress(data.pct, data.message || "", data.eta ?? null);
        setStage(data.message || "正在提取语音…");
        if (data.pct < 95) creepProgress(Math.min(95, data.pct + 5));
      } else if (event === "transcript") {
        state.lines = data.lines || [];
        applySavedEdits();
        renderTranscript();
        hideStage();
        setProgress(95, "正在整理文字…", null);
      } else if (event === "done") {
        hideStage();
        if (data.elapsed) $("elapsed").textContent = `${data.elapsed}s`;
        $("workspace").classList.remove("hidden");
        finishProgress();
      } else if (event === "error") {
        hideStage();
        failProgress("提取失败");
        showError(data.message || "提取失败");
      }
    });
  } catch (err) {
    const hint = err instanceof TypeError ? "。请确认服务已启动（python3 app.py）" : "";
    failProgress("提取失败");
    showError(`提取失败：${err.message}${hint}`);
  } finally {
    state.busyText = false;
    $("goBtn").disabled = false;
    $("elapsed").textContent = $("elapsed").textContent === "—" ? `${Math.round((performance.now() - started) / 1000)}s` : $("elapsed").textContent;
  }
}

/* ---------- AI 总结 ---------- */
async function ensureSummary(force = false) {
  if (!state.url) return;
  if (state.busySummary) return;
  if (!force && (state.summaryReady || state.summaryTried)) return;
  state.busySummary = true;
  state.summaryTried = true;
  if (force) {
    state.summary = "";
    state.summaryReady = false;
    state.chapterSummary = null;
    state.chapterKey = "";
    state.chapterTried = false;
    $("summaryBody").innerHTML = "";
  }
  $("summaryStats").textContent = "正在生成总结…";
  $("summaryEmpty").classList.add("hidden");
  const options = readSummaryControls();
  const label = TEMPLATE_LABELS[options.template] || "标准总结";
  try {
    await streamSSE(
      "/api/analyze",
      {
        url: state.url,
        refresh: force || $("refreshChk").checked,
        ai: getAiConfig(),
        options,
      },
      (event, data) => {
      if (event === "meta") {
        if (!state.content) renderMeta(data.content);
      } else if (event === "delta") {
        state.summary += data.text || "";
        scheduleSummaryRender();
      } else if (event === "summary") {
        state.summary = data.text || "";
        scheduleSummaryRender();
      } else if (event === "chapters") {
        if (!state.chapterSummary) {
          state.chapters = data.chapters || [];
          state.chapterPage = 1;
          renderChapters();
        }
      } else if (event === "done") {
        state.summaryReady = !!state.summary;
        $("summaryStats").textContent = state.summary
          ? `总结完成 · ${label}`
          : "暂无总结";
        if (state.mindmap.tree) renderMindmap(true);
        if (document.querySelector('.tab[data-tab="mindmap"]').classList.contains("active")) {
          renderMindmap(true);
        }
      } else if (event === "error") {
        $("summaryStats").textContent = "生成失败";
        showError(data.message || "总结生成失败");
      }
    });
  } catch (err) {
    $("summaryStats").textContent = "生成失败";
    showError(`总结失败：${err.message}`);
  } finally {
    state.busySummary = false;
  }
}

/* ---------- 章节总结 ---------- */
function chapterKey() {
  const focus = $("chapterFocus").value
    .split(/[,，、\n]+/)
    .map((s) => s.trim())
    .filter(Boolean)
    .join("|");
  return `${state.chapterMode}|${focus}`;
}

async function ensureChapterSummary(force = false) {
  if (!state.url || state.busyChapters) return;
  const key = chapterKey();
  if (!force && state.chapterSummary && state.chapterKey === key) {
    renderChapters();
    return;
  }
  if (!force && state.chapterTried && state.chapterKey === key) return;
  state.busyChapters = true;
  state.chapterTried = true;
  state.chapterKey = key;
  $("chapterStats").textContent = "正在生成章节总结…";
  $("chapterEmpty").classList.add("hidden");
  $("chapterOverview").classList.add("hidden");
  try {
    await streamSSE(
      "/api/chapters",
      {
        url: state.url,
        mode: state.chapterMode,
        focusTopics: $("chapterFocus").value.split(/[,，、\n]+/).map((s) => s.trim()).filter(Boolean),
        language: getSummaryOptions().language,
        refresh: force || $("refreshChk").checked,
        ai: getAiConfig(),
      },
      (event, data) => {
        if (event === "meta") {
          if (!state.content) renderMeta(data.content);
        } else if (event === "stage") {
          $("chapterStats").textContent = data.message || "正在生成章节总结…";
        } else if (event === "result") {
          state.chapterSummary = data;
          state.chapterMode = data.mode || state.chapterMode;
          state.chapters = data.chapters || [];
          state.chapterPage = 1;
          $("chapterTimeline").classList.toggle("active", state.chapterMode === "timeline");
          $("chapterThematic").classList.toggle("active", state.chapterMode === "thematic");
          $("focusWrap").classList.toggle("hidden", state.chapterMode !== "thematic");
          renderChapters();
        } else if (event === "done") {
          $("chapterStats").textContent = state.chapters.length
            ? `${state.chapterMode === "thematic" ? "主题章节" : "时间线章节"} · ${state.chapters.length} 章`
            : "暂无章节";
        } else if (event === "error") {
          $("chapterStats").textContent = "生成失败";
          showError(data.message || "章节总结生成失败");
        }
      }
    );
  } catch (err) {
    $("chapterStats").textContent = "生成失败";
    showError(`章节总结失败：${err.message}`);
  } finally {
    state.busyChapters = false;
  }
}

/* ---------- 文字稿润色 ---------- */
async function ensurePolish(force = false) {
  if (!state.url || state.busyPolish) return;
  if (!force && state.polish) return;
  if (!force && state.polishTried) return;
  state.busyPolish = true;
  state.polishTried = true;
  state.transcriptView = "polished";
  syncTranscriptTabs();
  state.transcriptPage = 1;
  $("transcriptStats").textContent = "正在润色文字稿…";
  try {
    await streamSSE(
      "/api/polish",
      {
        url: state.url,
        refresh: force || $("refreshChk").checked,
        ai: getAiConfig(),
      },
      (event, data) => {
        if (event === "meta") {
          if (!state.content) renderMeta(data.content);
        } else if (event === "stage") {
          $("transcriptStats").textContent = data.message || "正在润色文字稿…";
          if (state.transcriptView === "polished") renderTranscript();
        } else if (event === "result") {
          state.polish = data;
          state.transcriptPage = 1;
          renderTranscript();
        } else if (event === "done") {
          $("transcriptStats").textContent = state.polish
            ? `AI 润色完成 · ${state.polish.paragraphs.length} 段`
            : "润色完成";
        } else if (event === "error") {
          state.polishTried = false;
          $("transcriptStats").textContent = "润色失败";
          showError(data.message || "润色失败");
        }
      }
    );
  } catch (err) {
    state.polishTried = false;
    $("transcriptStats").textContent = "润色失败";
    showError(`润色失败：${err.message}`);
  } finally {
    state.busyPolish = false;
    if (state.transcriptView === "polished") renderTranscript();
  }
}

/* ---------- 字幕校对 ---------- */
async function ensureProofread(force = false) {
  if (!state.url || state.busyProofread) return;
  if (state.proofreadApplied && !force) return;
  state.busyProofread = true;
  $("proofreadBtn").disabled = true;
  $("transcriptStats").textContent = "正在校对字幕…";
  try {
    await streamSSE(
      "/api/proofread",
      {
        url: state.url,
        refresh: force || $("refreshChk").checked,
        ai: getAiConfig(),
      },
      (event, data) => {
        if (event === "meta") {
          if (!state.content) renderMeta(data.content);
        } else if (event === "stage") {
          $("transcriptStats").textContent = data.message || "正在校对字幕…";
        } else if (event === "result") {
          if (!state.originalLines) {
            state.originalLines = state.lines.map((line) => ({ ...line }));
          }
          state.lines = data.lines || [];
          state.proofreadApplied = true;
          state.transcriptView = "original";
          syncTranscriptTabs();
          $("proofreadBtn").textContent = "重新校对";
          $("proofreadRestore").classList.remove("hidden");
          state.transcriptPage = 1;
          renderTranscript();
          $("transcriptStats").textContent = `AI 校对完成 · ${state.lines.length} 句`;
        } else if (event === "done") {
          if (state.proofreadApplied) {
            $("transcriptStats").textContent = `AI 校对完成 · ${state.lines.length} 句`;
          }
        } else if (event === "error") {
          $("transcriptStats").textContent = "校对失败";
          showError(data.message || "字幕校对失败");
        }
      }
    );
  } catch (err) {
    $("transcriptStats").textContent = "校对失败";
    showError(`字幕校对失败：${err.message}`);
  } finally {
    state.busyProofread = false;
    $("proofreadBtn").disabled = false;
  }
}

function restoreOriginalLines() {
  if (!state.originalLines) return;
  state.lines = state.originalLines.map((line) => ({ ...line }));
  state.originalLines = null;
  state.proofreadApplied = false;
  state.transcriptView = "original";
  syncTranscriptTabs();
  $("proofreadBtn").textContent = "AI 校对";
  $("proofreadRestore").classList.add("hidden");
  state.transcriptPage = 1;
  renderTranscript();
}

/* ---------- 高光笔记 ---------- */
function renderHighlights() {
  const list = $("highlightList");
  const data = state.highlights;
  const items = (data && data.highlights) || [];
  $("highlightRegen").textContent = items.length ? "重新生成" : "生成高光";
  $("highlightStats").textContent = items.length
    ? `${data.title || "视频高光"} · ${items.length} 条`
    : "从字幕中挑选高光片段";
  if (!items.length) {
    list.innerHTML = "";
    $("highlightEmpty").classList.remove("hidden");
    return;
  }
  $("highlightEmpty").classList.add("hidden");
  list.innerHTML = items
    .map(
      (h) => `<div class="highlight-card" data-t="${h.start}">
        <span class="hl-time">${fmtTime(h.start)}</span>
        <div class="hl-body">
          <div class="hl-title">${escapeHtml(h.title || "高光片段")}</div>
          <div class="hl-quote">${escapeHtml(h.quote || "")}</div>
          ${h.comment ? `<div class="hl-comment">${escapeHtml(h.comment)}</div>` : ""}
        </div>
      </div>`
    )
    .join("");
}

async function ensureHighlights(force = false) {
  if (!state.url || state.busyHighlights) return;
  if (!force && state.highlights) return;
  if (!force && state.highlightsTried) return;
  state.busyHighlights = true;
  state.highlightsTried = true;
  $("highlightStats").textContent = "正在挑选高光片段…";
  $("highlightEmpty").classList.add("hidden");
  try {
    await streamSSE(
      "/api/highlights",
      {
        url: state.url,
        language: getSummaryOptions().language,
        refresh: force || $("refreshChk").checked,
        ai: getAiConfig(),
      },
      (event, data) => {
        if (event === "meta") {
          if (!state.content) renderMeta(data.content);
        } else if (event === "stage") {
          $("highlightStats").textContent = data.message || "正在挑选高光片段…";
        } else if (event === "result") {
          state.highlights = data;
          renderHighlights();
        } else if (event === "done") {
          renderHighlights();
        } else if (event === "error") {
          $("highlightStats").textContent = "生成失败";
          showError(data.message || "高光笔记生成失败");
        }
      }
    );
  } catch (err) {
    $("highlightStats").textContent = "生成失败";
    showError(`高光笔记生成失败：${err.message}`);
  } finally {
    state.busyHighlights = false;
  }
}

function exportHighlights() {
  const data = state.highlights;
  if (!data || !data.highlights || !data.highlights.length) {
    showError("请先生成高光笔记");
    return;
  }
  const parts = [`# 视频高光 · ${data.title || safeName()}`, ""];
  data.highlights.forEach((h) => {
    parts.push(`## [${fmtTime(h.start)}] ${h.title || "高光片段"}`);
    if (h.quote) parts.push("", `> ${h.quote}`);
    if (h.comment) parts.push("", h.comment);
    parts.push("");
  });
  download(`${safeName()}-高光.md`, parts.join("\n"));
}

/* ---------- 章节截图 ---------- */
async function ensureChapterShots() {
  if (!state.url || state.busyShots) return;
  if (!state.chapters.length) {
    showError("请先生成章节");
    return;
  }
  const timestamps = [];
  for (const chapter of state.chapters) {
    const point = Math.round(Number(chapter.start) * 100) / 100;
    if (Number.isFinite(point) && point >= 0 && !timestamps.includes(point)) {
      timestamps.push(point);
    }
  }
  if (!timestamps.length) return;
  state.busyShots = true;
  $("chapterShots").disabled = true;
  $("chapterStats").textContent = "正在抓取章节截图…";
  try {
    await streamSSE(
      "/api/screenshots",
      { url: state.url, timestamps, refresh: false },
      (event, data) => {
        if (event === "stage") {
          $("chapterStats").textContent = data.message || "正在抓取章节截图…";
        } else if (event === "result") {
          for (const shot of data.screenshots || []) {
            if (shot.success && shot.url) {
              state.chapterShots[shotKey(shot.timestamp)] = shot.url;
            }
          }
          renderChapters();
        } else if (event === "error") {
          showError(data.message || "截图失败");
        }
      }
    );
  } catch (err) {
    showError(`截图失败：${err.message}`);
  } finally {
    state.busyShots = false;
    $("chapterShots").disabled = false;
    $("chapterStats").textContent = state.chapters.length
      ? `${state.chapterMode === "thematic" ? "主题章节" : "时间线章节"} · ${state.chapters.length} 章`
      : "暂无章节";
  }
}

/* ---------- 双语字幕 ---------- */
async function runTranslation(force = false) {
  if (!state.url || state.busyTranslate) return;
  const lang = $("translateLang").value;
  if (
    !force &&
    state.translation &&
    state.translation.lang === lang &&
    translationComplete(state.translation)
  ) {
    return;
  }
  if (force) {
    state.translation = null;
    state.translatePage = 1;
    renderTranslate();
  }
  state.busyTranslate = true;
  $("translateBtn").disabled = true;
  $("translateProgress").classList.remove("hidden");
  $("translateBar").style.width = "0%";
  $("translateLabel").textContent = "正在准备字幕…";
  $("translateStats").textContent = "正在翻译…";
  try {
    await streamSSE(
      "/api/translate",
      {
        url: state.url,
        lang,
        refresh: force || $("refreshChk").checked,
        ai: getAiConfig(),
      },
      (event, data) => {
        if (event === "meta") {
          if (!state.content) renderMeta(data.content);
        } else if (event === "stage") {
          $("translateLabel").textContent = data.message || "正在翻译…";
        } else if (event === "progress") {
          const pct = Math.max(2, data.pct || 0);
          $("translateBar").style.width = `${pct}%`;
          $("translateLabel").textContent = `正在翻译 ${data.done || 0} / ${data.total || 0} 条…`;
        } else if (event === "translated") {
          state.translation = data;
          state.translatePage = 1;
          renderTranslate();
          const total = state.lines.length || data.lines.length;
          const done = translatedCount(data.lines);
          $("translateStats").textContent =
            done < total ? `已翻译 ${done} / ${total} 条，可继续翻译` : `翻译完成 · ${total} 条 · ${lang}`;
        } else if (event === "done") {
          $("translateProgress").classList.add("hidden");
          if (state.translation) {
            const total = state.lines.length || state.translation.lines.length;
            const done = translatedCount(state.translation.lines);
            $("translateStats").textContent =
              done < total
                ? `已翻译 ${done} / ${total} 条，再次点击「继续翻译」`
                : `翻译完成 · ${total} 条 · ${lang}`;
          } else {
            $("translateStats").textContent = "翻译完成";
          }
        } else if (event === "error") {
          $("translateProgress").classList.add("hidden");
          $("translateStats").textContent = "翻译失败";
          showError(data.message || "翻译失败");
        }
      }
    );
  } catch (err) {
    $("translateProgress").classList.add("hidden");
    $("translateStats").textContent = "翻译失败";
    showError(`翻译失败：${err.message}`);
  } finally {
    state.busyTranslate = false;
    $("translateBtn").disabled = false;
  }
}

function exportTranslationSrt() {
  const data = state.translation;
  if (!data || !data.lines || !data.lines.length) {
    showError("请先翻译字幕");
    return;
  }
  const body = data.lines
    .map((line, i) => {
      const end = line.end || line.start + 3;
      return `${i + 1}\n${srtTime(line.start)} --> ${srtTime(end)}\n${line.text || ""}\n${line.translation || ""}\n`;
    })
    .join("\n");
  download(`${safeName()}.${data.lang}.srt`, body);
}

/* ---------- AI 对话 ---------- */
async function sendChat(text) {
  text = String(text || "").trim();
  if (!text || !state.url || state.busyChat) return;
  state.busyChat = true;
  $("chatSend").disabled = true;
  $("chatInput").value = "";
  state.chatMessages.push({ role: "user", content: text });
  state.chatMessages.push({ role: "assistant", content: "" });
  renderChat();
  const payload = state.chatMessages
    .slice(0, -1)
    .map((m) => ({ role: m.role, content: m.content }));
  try {
    await streamSSE(
      "/api/chat",
      { url: state.url, messages: payload, ai: getAiConfig() },
      (event, data) => {
        if (event === "delta") {
          state.chatMessages[state.chatMessages.length - 1].content += data.text || "";
          scheduleChatRender();
        } else if (event === "done") {
          const last = state.chatMessages[state.chatMessages.length - 1];
          if (!last.content) last.content = "（模型没有返回内容，请重试）";
          scheduleChatRender();
        } else if (event === "error") {
          const last = state.chatMessages[state.chatMessages.length - 1];
          last.content = last.content || `回答失败：${data.message || "未知错误"}`;
          scheduleChatRender();
          showError(data.message || "回答失败");
        }
      }
    );
  } catch (err) {
    const last = state.chatMessages[state.chatMessages.length - 1];
    last.content = last.content || `回答失败：${err.message}`;
    scheduleChatRender();
    showError(`回答失败：${err.message}`);
  } finally {
    state.busyChat = false;
    $("chatSend").disabled = false;
  }
}

/* ---------- 文章 ---------- */
async function runArticle(force = false) {
  if (!state.url || state.busyArticle) return;
  if (!force && state.articleReady) return;
  state.busyArticle = true;
  if (force) {
    state.article = "";
    state.articleReady = false;
    $("articleBody").innerHTML = "";
    $("articleEmpty").classList.remove("hidden");
  }
  $("articleStats").textContent = "正在撰写文章…";
  try {
    await streamSSE(
      "/api/article",
      { url: state.url, refresh: force || $("refreshChk").checked, ai: getAiConfig() },
      (event, data) => {
        if (event === "meta") {
          if (!state.content) renderMeta(data.content);
        } else if (event === "stage") {
          $("articleStats").textContent = data.message || "正在撰写文章…";
        } else if (event === "article") {
          state.article = data.text || data || "";
          scheduleArticleRender();
        } else if (event === "delta") {
          state.article += data.text || "";
          scheduleArticleRender();
        } else if (event === "done") {
          state.articleReady = !!state.article;
          $("articleStats").textContent = state.article ? "文章生成完成" : "暂无文章";
          $("articleRegen").textContent = state.article ? "重新生成" : "生成文章";
        } else if (event === "error") {
          $("articleStats").textContent = "生成失败";
          showError(data.message || "文章生成失败");
        }
      }
    );
  } catch (err) {
    $("articleStats").textContent = "生成失败";
    showError(`文章生成失败：${err.message}`);
  } finally {
    state.busyArticle = false;
  }
}

/* ---------- 合集 / 知识库 ---------- */
function collectionStatusLabel(status) {
  return (
    {
      ready: "已总结",
      summarizing: "总结中",
      error: "总结失败",
      pending: "待总结",
    }[status] || "待总结"
  );
}

function openCollections() {
  $("collectionsMask").classList.remove("hidden");
  loadCollections();
}

function closeCollections() {
  $("collectionsMask").classList.add("hidden");
}

async function loadCollections() {
  try {
    const resp = await fetch("/api/collections");
    const data = await resp.json();
    state.collections = data.collections || [];
    if (!state.collections.some((c) => c.id === state.currentCollectionId)) {
      state.currentCollectionId = state.collections[0]?.id || "";
    }
    renderCollectionSidebar();
    if (state.currentCollectionId) {
      await loadCollectionDetail(state.currentCollectionId);
    } else {
      state.currentCollection = null;
      renderCollectionDetail();
    }
  } catch (err) {
    showError(`加载合集失败：${err.message}`);
  }
}

function renderCollectionSidebar() {
  const list = $("collectionList");
  if (!state.collections.length) {
    list.innerHTML = '<div class="collection-empty">还没有合集，先新建一个</div>';
    return;
  }
  list.innerHTML = state.collections
    .map(
      (c) => `<button class="collection-item-btn${c.id === state.currentCollectionId ? " active" : ""}" data-id="${c.id}" type="button">
        <b>${escapeHtml(c.name)}</b>
        <span>${c.itemCount || 0} 个视频 · ${c.readyCount || 0} 个已总结</span>
      </button>`
    )
    .join("");
}

async function selectCollection(id) {
  state.currentCollectionId = id;
  state.collectionChat = [];
  try {
    localStorage.setItem("video2text.collection.current", id);
  } catch {}
  renderCollectionSidebar();
  await loadCollectionDetail(id);
}

async function loadCollectionDetail(id) {
  try {
    const resp = await fetch(`/api/collections/${id}`);
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    state.currentCollection = await resp.json();
    state.collectionSummaryDraft = state.currentCollection.summary || "";
    renderCollectionDetail();
    renderCollectionChat();
    if (state.currentCollectionId !== id) return;
    try {
      localStorage.setItem("video2text.collection.current", id);
    } catch {}
  } catch (err) {
    showError(`加载合集失败：${err.message}`);
  }
}

function renderCollectionDetail() {
  const c = state.currentCollection;
  const items = (c && c.items) || [];
  $("collectionTitleText").textContent = c ? c.name : "选择一个合集";
  $("collectionMeta").textContent = c
    ? `${items.length} 个视频 · ${items.filter((i) => i.status === "ready").length} 个已总结`
    : "还没有选择合集";
  $("collectionAddCurrent").disabled = !c || !state.url;
  $("collectionSummarize").disabled = !c || !items.length;
  $("collectionDelete").disabled = !c;
  $("collectionExport").disabled = !c || (!c.summary && !items.length);
  $("collectionSummaryStats").textContent = c
    ? c.summary
      ? "合集总览"
      : "批量总结后会生成合集总览"
    : "批量总结后会生成合集总览";
  $("collectionSummaryBody").innerHTML = renderMarkdown(
    (c && (state.collectionSummaryDraft || c.summary)) || ""
  );

  const box = $("collectionItems");
  if (!items.length) {
    box.innerHTML = '<div class="collection-empty">合集里还没有视频。先在主页面提取一个视频，再点「加入当前视频」。</div>';
    return;
  }
  box.innerHTML = items
    .map(
      (item, index) => `<div class="collection-video">
        <div class="collection-video-main">
          <div class="collection-video-title">${index + 1}. ${escapeHtml(item.title || item.url)}</div>
          <div class="collection-video-meta">${escapeHtml(item.author || "未知作者")} · ${fmtTime(item.duration || 0)} · ${collectionStatusLabel(item.status)}</div>
          <div class="collection-video-summary">${escapeHtml(item.summary || item.error || "待总结")}</div>
        </div>
        <div class="collection-video-actions">
          <button class="ghost" type="button" data-action="open" data-url="${escapeHtml(item.url)}">打开</button>
          <button class="ghost" type="button" data-action="remove" data-url="${escapeHtml(item.url)}">移除</button>
        </div>
      </div>`
    )
    .join("");
}

let collectionSummaryScheduled = false;
function scheduleCollectionSummaryRender() {
  if (collectionSummaryScheduled) return;
  collectionSummaryScheduled = true;
  requestAnimationFrame(() => {
    collectionSummaryScheduled = false;
    $("collectionSummaryBody").innerHTML = renderMarkdown(state.collectionSummaryDraft);
    $("collectionSummaryStats").textContent = state.collectionSummaryDraft
      ? "合集总览"
      : "批量总结后会生成合集总览";
  });
}

async function createCollection() {
  const name = $("collectionName").value.trim();
  if (!name) {
    showError("请输入合集名称");
    return;
  }
  try {
    const resp = await fetch("/api/collections", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ name }),
    });
    const data = await resp.json();
    if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`);
    $("collectionName").value = "";
    state.currentCollectionId = data.id;
    await loadCollections();
  } catch (err) {
    showError(`新建合集失败：${err.message}`);
  }
}

async function deleteCurrentCollection() {
  const c = state.currentCollection;
  if (!c) return;
  if (!window.confirm(`确定删除合集「${c.name}」？视频和总结记录会一起删除。`)) return;
  try {
    await fetch(`/api/collections/${c.id}`, { method: "DELETE" });
    state.currentCollectionId = "";
    state.currentCollection = null;
    try {
      localStorage.removeItem("video2text.collection.current");
    } catch {}
    await loadCollections();
  } catch (err) {
    showError(`删除合集失败：${err.message}`);
  }
}

async function addCurrentToCollection() {
  const c = state.currentCollection;
  if (!c) return;
  if (!state.url) {
    showError("请先在主页面提取一个视频");
    return;
  }
  try {
    const resp = await fetch(`/api/collections/${c.id}/items`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ url: state.url }),
    });
    const data = await resp.json();
    if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`);
    state.currentCollection = data;
    await loadCollections();
  } catch (err) {
    showError(`加入合集失败：${err.message}`);
  }
}

async function removeCollectionItem(url) {
  const c = state.currentCollection;
  if (!c) return;
  try {
    const resp = await fetch(`/api/collections/${c.id}/items`, {
      method: "DELETE",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ url }),
    });
    const data = await resp.json();
    if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`);
    state.currentCollection = data;
    await loadCollections();
  } catch (err) {
    showError(`移除失败：${err.message}`);
  }
}

async function summarizeCollection(force = false) {
  const c = state.currentCollection;
  if (!c || state.collectionBusy) return;
  state.collectionBusy = true;
  state.collectionSummaryDraft = c.summary || "";
  $("collectionSummarize").disabled = true;
  $("collectionAddCurrent").disabled = true;
  $("collectionProgress").classList.remove("hidden");
  $("collectionBar").style.width = "0%";
  $("collectionLabel").textContent = "正在准备…";
  try {
    await streamSSE(
      `/api/collections/${c.id}/summarize`,
      {
        refresh: force,
        ai: getAiConfig(),
        language: getSummaryOptions().language,
      },
      (event, data) => {
        if (event === "stage") {
          $("collectionLabel").textContent = data.message || "正在处理…";
          if (data.stage === "aggregate") $("collectionBar").style.width = "92%";
        } else if (event === "progress") {
          const pct = data.total ? Math.round((data.done / data.total) * 85) : 0;
          $("collectionBar").style.width = `${pct}%`;
          $("collectionLabel").textContent = `已处理 ${data.done || 0}/${data.total || 0} 个视频`;
        } else if (event === "item") {
          const item = ((state.currentCollection || {}).items || []).find(
            (x) => x.url === data.url
          );
          if (item) {
            item.status = data.status;
            item.summary = data.summary || item.summary;
            item.error = data.error || "";
            renderCollectionDetail();
          }
        } else if (event === "delta") {
          state.collectionSummaryDraft += data.text || "";
          scheduleCollectionSummaryRender();
        } else if (event === "summary") {
          state.collectionSummaryDraft = data.text || state.collectionSummaryDraft;
          scheduleCollectionSummaryRender();
        } else if (event === "done") {
          $("collectionBar").style.width = "100%";
          $("collectionLabel").textContent = "合集总结完成";
        } else if (event === "error") {
          $("collectionLabel").textContent = "生成失败";
          showError(data.message || "合集总结失败");
        }
      }
    );
  } catch (err) {
    $("collectionLabel").textContent = "生成失败";
    showError(`合集总结失败：${err.message}`);
  } finally {
    state.collectionBusy = false;
    $("collectionSummarize").disabled = false;
    $("collectionAddCurrent").disabled = !state.url;
    setTimeout(() => $("collectionProgress").classList.add("hidden"), 2500);
    await loadCollections();
  }
}

function renderCollectionChat() {
  const box = $("collectionChatList");
  if (!state.collectionChat.length) {
    box.innerHTML = '<div class="chat-hint">可以问：这些视频的共同结论是什么？有哪些分歧？</div>';
    return;
  }
  box.innerHTML = state.collectionChat
    .map((m) => {
      if (m.role === "user") {
        return `<div class="msg user"><div class="bubble">${escapeHtml(m.content).replace(/\n/g, "<br>")}</div></div>`;
      }
      return `<div class="msg assistant"><div class="bubble">${renderMarkdown(
        m.content || (state.collectionBusyChat ? "…" : "")
      )}</div></div>`;
    })
    .join("");
  box.scrollTop = box.scrollHeight;
}

let collectionChatScheduled = false;
function scheduleCollectionChatRender() {
  if (collectionChatScheduled) return;
  collectionChatScheduled = true;
  requestAnimationFrame(() => {
    collectionChatScheduled = false;
    renderCollectionChat();
  });
}

async function sendCollectionChat(text) {
  text = String(text || "").trim();
  const c = state.currentCollection;
  if (!text || !c || state.collectionBusyChat) return;
  if (!(c.items || []).length) {
    showError("合集里还没有视频");
    return;
  }
  state.collectionBusyChat = true;
  $("collectionChatSend").disabled = true;
  $("collectionChatInput").value = "";
  state.collectionChat.push({ role: "user", content: text });
  state.collectionChat.push({ role: "assistant", content: "" });
  renderCollectionChat();
  const payload = state.collectionChat
    .slice(0, -1)
    .map((m) => ({ role: m.role, content: m.content }));
  try {
    await streamSSE(
      `/api/collections/${c.id}/chat`,
      { messages: payload, ai: getAiConfig() },
      (event, data) => {
        if (event === "delta") {
          state.collectionChat[state.collectionChat.length - 1].content += data.text || "";
          scheduleCollectionChatRender();
        } else if (event === "done") {
          const last = state.collectionChat[state.collectionChat.length - 1];
          if (!last.content) last.content = "（模型没有返回内容，请重试）";
          scheduleCollectionChatRender();
        } else if (event === "error") {
          const last = state.collectionChat[state.collectionChat.length - 1];
          last.content = last.content || `回答失败：${data.message || "未知错误"}`;
          scheduleCollectionChatRender();
          showError(data.message || "合集问答失败");
        }
      }
    );
  } catch (err) {
    const last = state.collectionChat[state.collectionChat.length - 1];
    last.content = last.content || `回答失败：${err.message}`;
    scheduleCollectionChatRender();
    showError(`合集问答失败：${err.message}`);
  } finally {
    state.collectionBusyChat = false;
    $("collectionChatSend").disabled = false;
  }
}

function exportCollection() {
  const c = state.currentCollection;
  if (!c) return;
  const parts = [`# 合集：${c.name}`, ""];
  if (c.summary) parts.push("## 合集总结", "", c.summary, "");
  if ((c.items || []).length) {
    parts.push("## 视频列表", "");
    c.items.forEach((item, index) => {
      parts.push(`### ${index + 1}. ${item.title || item.url}`);
      parts.push(`- 链接：${item.url}`);
      if (item.author) parts.push(`- 作者：${item.author}`);
      if (item.summary) parts.push("", item.summary);
      parts.push("");
    });
  }
  const name = c.name.replace(/[\\/:*?"<>|]/g, "_").slice(0, 60) || "collection";
  download(`${name}-合集.md`, parts.join("\n"));
}

/* ---------- 视频 / 音频下载 ---------- */
async function runDownload(kind) {
  if (!state.url || state.busyDownload) return;
  state.busyDownload = true;
  $("downloadVideoBtn").disabled = true;
  $("downloadAudioBtn").disabled = true;
  $("downloadProgress").classList.remove("hidden");
  $("downloadBar").style.width = "0%";
  $("downloadLabel").textContent = "正在解析视频流…";
  try {
    await streamSSE(
      "/api/download",
      { url: state.url, kind, refresh: false },
      (event, data) => {
        if (event === "stage") {
          $("downloadLabel").textContent = data.message || "正在准备下载…";
        } else if (event === "progress") {
          const pct = Math.max(0, Math.min(100, Number(data.pct) || 0));
          $("downloadBar").style.width = `${pct}%`;
          $("downloadLabel").textContent = `${data.message || "正在下载"} ${pct}%`;
        } else if (event === "result") {
          $("downloadBar").style.width = "100%";
          const mb = data.size ? (data.size / 1048576).toFixed(1) : "?";
          $("downloadLabel").textContent = `已生成 ${mb} MB，浏览器开始下载…`;
          const link = document.createElement("a");
          link.href = data.url;
          link.download = data.filename || "";
          document.body.appendChild(link);
          link.click();
          link.remove();
        } else if (event === "done") {
          $("downloadLabel").textContent = "下载完成";
          setTimeout(() => $("downloadProgress").classList.add("hidden"), 2200);
        } else if (event === "error") {
          $("downloadLabel").textContent = "下载失败";
          showError(data.message || "下载失败");
        }
      }
    );
  } catch (err) {
    $("downloadLabel").textContent = "下载失败";
    showError(`下载失败：${err.message}`);
  } finally {
    state.busyDownload = false;
    $("downloadVideoBtn").disabled = false;
    $("downloadAudioBtn").disabled = false;
  }
}

/* ---------- 导出 ---------- */
function polishedParagraphs() {
  return (state.polish && state.polish.paragraphs) || [];
}

function plainText() {
  if (state.transcriptView === "polished" && polishedParagraphs().length) {
    return polishedParagraphs()
      .map((p) => p.polished || p.text)
      .join("\n\n");
  }
  return state.lines.map((s) => s.text).join("\n");
}

function download(name, content, type = "text/plain;charset=utf-8") {
  const blob = new Blob([content], { type });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
  URL.revokeObjectURL(a.href);
}

function safeName() {
  const title = (state.content || {}).title || "transcript";
  return title.replace(/[\\/:*?"<>|]/g, "_").slice(0, 60);
}

function exportTxt() {
  if (state.transcriptView === "polished" && polishedParagraphs().length) {
    const body = polishedParagraphs()
      .map((p) => `[${fmtTime(p.start)}] ${p.polished || p.text}`)
      .join("\n\n");
    download(`${safeName()}-润色.txt`, body);
    return;
  }
  if (!state.lines.length) return;
  const body = state.lines.map((s) => `[${fmtTime(s.start)}] ${s.text}`).join("\n");
  download(`${safeName()}.txt`, body);
}

function exportSrt() {
  if (state.transcriptView === "polished" && polishedParagraphs().length) {
    const body = polishedParagraphs()
      .map(
        (p, i) =>
          `${i + 1}\n${srtTime(p.start)} --> ${srtTime(p.end || p.start + 5)}\n${p.polished || p.text}\n`
      )
      .join("\n");
    download(`${safeName()}-润色.srt`, body);
    return;
  }
  if (!state.lines.length) return;
  const body = state.lines
    .map((s, i) => `${i + 1}\n${srtTime(s.start)} --> ${srtTime(s.end || s.start + 3)}\n${s.text}\n`)
    .join("\n");
  download(`${safeName()}.srt`, body);
}

function exportMarkdown() {
  if (!state.summary) return;
  const c = state.content || {};
  const parts = [`# ${c.title || "视频总结"}`, "", c.url || "", "", state.summary, ""];
  if (state.chapters.length) {
    parts.push("## 章节", "");
    state.chapters.forEach((ch) => parts.push(`- [${fmtTime(ch.start)}] ${ch.title}${ch.summary ? " — " + ch.summary : ""}`));
  }
  download(`${safeName()}.md`, parts.join("\n"));
}

function exportArticle() {
  if (!state.article) {
    showError("请先生成文章");
    return;
  }
  download(`${safeName()}-文章.md`, state.article);
}

async function copy(text, btn) {
  if (!text) return;
  await navigator.clipboard.writeText(text);
  const old = btn.textContent;
  btn.textContent = "已复制";
  setTimeout(() => (btn.textContent = old), 1200);
}

/* ---------- 事件绑定 ---------- */
function bind() {
  $("goBtn").addEventListener("click", () => {
    const url = $("urlInput").value.trim();
    if (!url) { showError("请先粘贴视频链接"); return; }
    extractText(url);
  });
  $("urlInput").addEventListener("keydown", (e) => { if (e.key === "Enter") $("goBtn").click(); });

  $("collectionsBtn").addEventListener("click", openCollections);
  $("collectionsClose").addEventListener("click", closeCollections);
  $("collectionsMask").addEventListener("click", (e) => {
    if (e.target === $("collectionsMask")) closeCollections();
  });
  $("collectionCreate").addEventListener("click", createCollection);
  $("collectionName").addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      createCollection();
    }
  });
  $("collectionList").addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-id]");
    if (btn) selectCollection(btn.dataset.id);
  });
  $("collectionAddCurrent").addEventListener("click", addCurrentToCollection);
  $("collectionSummarize").addEventListener("click", () => summarizeCollection(false));
  $("collectionDelete").addEventListener("click", deleteCurrentCollection);
  $("collectionExport").addEventListener("click", exportCollection);
  $("collectionItems").addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-action]");
    if (!btn) return;
    const url = btn.dataset.url;
    if (btn.dataset.action === "open" && url) {
      closeCollections();
      $("urlInput").value = url;
      extractText(url);
    } else if (btn.dataset.action === "remove" && url) {
      removeCollectionItem(url);
    }
  });
  $("collectionChatForm").addEventListener("submit", (e) => {
    e.preventDefault();
    sendCollectionChat($("collectionChatInput").value);
  });
  $("collectionChatClear").addEventListener("click", () => {
    if (state.collectionBusyChat) return;
    state.collectionChat = [];
    renderCollectionChat();
  });

  $("settingsBtn").addEventListener("click", openSettings);
  $("settingsClose").addEventListener("click", closeSettings);
  $("settingsMask").addEventListener("click", (e) => {
    if (e.target === $("settingsMask")) closeSettings();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      closeSettings();
      closeCollections();
    }
  });
  $("settingsSave").addEventListener("click", () => {
    const cfg = {};
    for (const [key, id] of [
      ["baseUrl", "cfgBase"],
      ["apiKey", "cfgKey"],
      ["model", "cfgModel"],
    ]) {
      const value = $(id).value.trim();
      if (value) cfg[key] = value;
    }
    saveAiConfig(cfg);
    closeSettings();
  });
  $("settingsClear").addEventListener("click", () => {
    $("cfgBase").value = "";
    $("cfgKey").value = "";
    $("cfgModel").value = "";
    saveAiConfig(null);
    closeSettings();
  });

  document.querySelectorAll(".tab").forEach((tab) =>
    tab.addEventListener("click", () => {
      document.querySelectorAll(".tab").forEach((t) => {
        t.classList.remove("active");
        t.setAttribute("aria-selected", "false");
      });
      document.querySelectorAll(".tab-panel").forEach((p) => p.classList.remove("active"));
      tab.classList.add("active");
      tab.setAttribute("aria-selected", "true");
      const name = tab.dataset.tab;
      $(`panel-${name}`).classList.add("active");
      if (name === "summary") ensureSummary();
      if (name === "chapters") ensureChapterSummary();
      if (name === "highlights") ensureHighlights();
      if (name === "mindmap") {
        if (state.summary) {
          renderMindmap();
          requestAnimationFrame(centerMindmap);
        } else {
          ensureSummary().then(() => renderMindmap(true));
        }
      }
      if (name === "chat") scrollChat();
    })
  );

  document.addEventListener("click", (e) => {
    const ts = e.target.closest(".ts");
    if (ts) { seekTo(Number(ts.dataset.t)); return; }
    const shot = e.target.closest(".chapter-shot");
    if (shot) {
      window.open(shot.src, "_blank");
      return;
    }
    const highlight = e.target.closest(".highlight-card");
    if (highlight) {
      seekTo(Number(highlight.dataset.t));
      return;
    }
    const sub = e.target.closest(".sub-row");
    if (sub) {
      if (state.editMode && e.target.closest('[contenteditable="true"]')) return;
      document.querySelectorAll(".sub-row.active").forEach((el) => el.classList.remove("active"));
      sub.classList.add("active");
      seekTo(Number(sub.dataset.t));
      return;
    }
    const chapter = e.target.closest(".chapter");
    if (chapter) seekTo(Number(chapter.dataset.t));
  });

  $("subSearch").addEventListener("input", () => {
    state.transcriptPage = 1;
    renderTranscript();
  });
  $("copyTextBtn").addEventListener("click", (e) => copy(plainText(), e.target));
  $("exportTxtBtn").addEventListener("click", exportTxt);
  $("exportSrtBtn").addEventListener("click", exportSrt);
  $("copySummaryBtn").addEventListener("click", (e) => copy(state.summary, e.target));
  $("exportMdBtn").addEventListener("click", exportMarkdown);

  $("transcriptView").addEventListener("click", (e) => {
    const btn = e.target.closest(".seg");
    if (!btn) return;
    state.transcriptView = btn.dataset.view;
    state.transcriptPage = 1;
    if (state.transcriptView === "polished" && state.editMode) {
      state.editMode = false;
      updateEditToggle();
    }
    syncTranscriptTabs();
    if (state.transcriptView === "polished" && !state.polish) ensurePolish();
    else renderTranscript();
  });
  $("polishRegen").addEventListener("click", () => ensurePolish(true));
  $("proofreadBtn").addEventListener("click", () => ensureProofread(state.proofreadApplied));
  $("proofreadRestore").addEventListener("click", restoreOriginalLines);
  $("editToggle").addEventListener("click", toggleEditMode);

  document.addEventListener("input", (e) => {
    const cell = e.target.closest('.sx[contenteditable="true"]');
    if (!cell || !state.editMode) return;
    const index = Number(cell.dataset.index);
    if (!Number.isInteger(index) || !state.lines[index]) return;
    const text = cell.textContent.replace(/\s+/g, " ").trim();
    if (text) state.lines[index].text = text;
  });
  document.addEventListener("focusout", (e) => {
    if (e.target.closest('.sx[contenteditable="true"]')) saveSubtitleEdits();
  });

  for (const id of ["sumTemplate", "sumLang", "sumDetail", "sumEmoji", "sumTs"]) {
    $(id).addEventListener("change", () => {
      readSummaryControls();
      if (state.summary) $("summaryStats").textContent = "设置已变更，点击「重新生成」";
    });
  }
  $("sumCustomPrompt").addEventListener("change", () => {
    readSummaryControls();
    if (state.summary) $("summaryStats").textContent = "设置已变更，点击「重新生成」";
  });
  $("sumRegen").addEventListener("click", () => ensureSummary(true));

  $("chapterTimeline").addEventListener("click", () => {
    state.chapterMode = "timeline";
    $("chapterTimeline").classList.add("active");
    $("chapterThematic").classList.remove("active");
    $("focusWrap").classList.add("hidden");
    if (state.chapterSummary && state.chapterSummary.mode === "timeline") {
      state.chapters = state.chapterSummary.chapters || state.chapters;
      renderChapters();
    }
  });
  $("chapterThematic").addEventListener("click", () => {
    state.chapterMode = "thematic";
    $("chapterThematic").classList.add("active");
    $("chapterTimeline").classList.remove("active");
    $("focusWrap").classList.remove("hidden");
  });
  $("chapterRegen").addEventListener("click", () => ensureChapterSummary(true));
  $("chapterShots").addEventListener("click", ensureChapterShots);

  $("downloadVideoBtn").addEventListener("click", () => runDownload("video"));
  $("downloadAudioBtn").addEventListener("click", () => runDownload("audio"));

  $("highlightRegen").addEventListener("click", () => ensureHighlights(true));
  $("highlightExport").addEventListener("click", exportHighlights);

  $("mindmapZoomIn").addEventListener("click", () => zoomMindmap(0.15));
  $("mindmapZoomOut").addEventListener("click", () => zoomMindmap(-0.15));
  $("mindmapReset").addEventListener("click", () => {
    state.mindmap.scale = 1;
    state.mindmap.panX = 0;
    state.mindmap.panY = 0;
    applyMindmapTransform();
  });
  $("mindmapExport").addEventListener("click", exportMindmap);
  $("mindmapWrap").addEventListener(
    "wheel",
    (e) => {
      if (!e.ctrlKey && !e.metaKey) return;
      e.preventDefault();
      zoomMindmap(e.deltaY > 0 ? -0.1 : 0.1);
    },
    { passive: false }
  );
  let drag = null;
  $("mindmapWrap").addEventListener("mousedown", (e) => {
    if (!state.mindmap.tree) return;
    drag = { x: e.clientX, y: e.clientY, px: state.mindmap.panX, py: state.mindmap.panY, moved: false };
    state.mindmap.moved = false;
  });
  window.addEventListener("mousemove", (e) => {
    if (!drag) return;
    const dx = e.clientX - drag.x;
    const dy = e.clientY - drag.y;
    if (Math.abs(dx) + Math.abs(dy) > 4) {
      drag.moved = true;
      state.mindmap.moved = true;
      state.mindmap.panX = drag.px + dx;
      state.mindmap.panY = drag.py + dy;
      $("mindmapWrap").classList.add("dragging");
      applyMindmapTransform();
    }
  });
  window.addEventListener("mouseup", () => {
    if (!drag) return;
    drag = null;
    $("mindmapWrap").classList.remove("dragging");
    setTimeout(() => { state.mindmap.moved = false; }, 0);
  });

  $("translateBtn").addEventListener("click", () => {
    const lang = $("translateLang").value;
    const complete =
      state.translation &&
      state.translation.lang === lang &&
      translationComplete(state.translation);
    runTranslation(!!complete);
  });
  $("translateOnly").addEventListener("change", () => {
    $("translateList").classList.toggle("only-translation", $("translateOnly").checked);
  });
  $("translateLang").addEventListener("change", () => {
    state.translation = null;
    state.translatePage = 1;
    renderTranslate();
    $("translateStats").textContent = "选择目标语言后翻译字幕";
  });
  $("translateExport").addEventListener("click", exportTranslationSrt);

  $("chatForm").addEventListener("submit", (e) => {
    e.preventDefault();
    sendChat($("chatInput").value);
  });
  $("chatClear").addEventListener("click", () => {
    if (state.busyChat) return;
    state.chatMessages = [];
    renderChat();
  });
  $("chatSuggest").addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-q]");
    if (!btn) return;
    $("chatInput").value = btn.dataset.q;
    sendChat(btn.dataset.q);
  });

  $("articleRegen").addEventListener("click", () => runArticle(true));
  $("articleCopy").addEventListener("click", (e) => copy(state.article, e.target));
  $("articleExport").addEventListener("click", exportArticle);
}

async function boot() {
  bind();
  syncSummaryControls();
  try {
    serverModelInfo = await (await fetch("/api/health")).json();
  } catch {
    serverModelInfo = null;
  }
  updateModelTag();
  const url = new URLSearchParams(location.search).get("url");
  if (url) {
    $("urlInput").value = url;
    extractText(url);
  }
}

boot();
