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

async function readError(res) {
  try {
    const data = await res.json();
    if (data && data.error) return data.error;
  } catch { /* 非 JSON */ }
  return `请求失败 HTTP ${res.status}`;
}

async function api(path, options = {}) {
  const res = await fetch(path, {
    ...options,
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", ...(options.headers || {}) },
  });
  if (res.status === 401) {
    const error = new Error(await readError(res));
    error.status = 401;
    throw error;
  }
  if (!res.ok) throw new Error(await readError(res));
  if (res.status === 204) return null;
  const text = await res.text();
  return text ? JSON.parse(text) : null;
}

function paintLock(message) {
  const input = h("input", {
    type: "password",
    autocomplete: "current-password",
    required: "required",
    placeholder: "管理口令",
  });
  const error = h("p", { class: "manage-error", text: message || "" });
  if (!message) error.hidden = true;
  const form = h("form", { class: "manage-lock" },
    h("h1", { text: "管理" }),
    h("p", { class: "muted", text: "这里只负责删除缓存、下载文件和合集。口令在服务器的 APP_TOKEN 或 data/app.token。" }),
    h("label", { text: "管理口令" }),
    input,
    error,
    h("button", { class: "primary", type: "submit", text: "进入" }),
    h("a", { href: "/", text: "返回转写" }),
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const button = form.querySelector("button");
    if (button) button.disabled = true;
    try {
      const res = await fetch("/api/v1/session", {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ token: input.value }),
      });
      if (!res.ok) {
        error.hidden = false;
        error.textContent = await readError(res);
        if (button) button.disabled = false;
        input.focus();
        return;
      }
      await paintDesk();
    } catch {
      error.hidden = false;
      error.textContent = "连接失败";
      if (button) button.disabled = false;
    }
  });
  document.querySelector("#manage").replaceChildren(form);
  input.focus();
}

function videoLine(video, actions) {
  return h("div", { class: "manage-item" },
    h("div", {},
      h("b", { text: video.title || video.url }),
      h("span", { text: [video.author, video.url].filter(Boolean).join(" · ") })),
    h("div", { class: "tools" }, ...actions),
  );
}

async function paintDesk() {
  let data;
  try {
    data = await api("/api/v1/admin/catalog");
  } catch (error) {
    if (error.status === 401) {
      paintLock("");
      return;
    }
    paintLock(error.message);
    return;
  }
  const collections = data.collections || [];
  const videos = data.videos || [];
  const collectionBox = h("section", { class: "manage-card" }, h("h2", { text: "合集" }));
  if (!collections.length) collectionBox.append(h("p", { class: "muted", text: "还没有合集" }));
  for (const collection of collections) {
    const remove = h("button", { class: "ghost danger", type: "button", text: "删除合集" });
    remove.addEventListener("click", async () => {
      if (!confirm(`删除合集「${collection.name || "未命名"}」？其中不再被其它合集使用的视频，缓存和下载文件也会一起删除。`)) return;
      remove.disabled = true;
      try {
        await api(`/api/v1/collections/${encodeURIComponent(collection.id)}`, { method: "DELETE" });
        await paintDesk();
      } catch (error) {
        remove.disabled = false;
        alert(error.message);
      }
    });
    const items = h("div", { class: "manage-items" });
    for (const video of collection.items || []) {
      const drop = h("button", { class: "ghost", type: "button", text: "移出合集" });
      drop.addEventListener("click", async () => {
        drop.disabled = true;
        try {
          await api(`/api/v1/collections/${encodeURIComponent(collection.id)}/items`, {
            method: "DELETE",
            body: JSON.stringify({ url: video.url }),
          });
          await paintDesk();
        } catch (error) {
          drop.disabled = false;
          alert(error.message);
        }
      });
      items.append(videoLine(video, [drop, purgeButton(video.url)]));
    }
    collectionBox.append(h("div", { class: "manage-row" },
      h("div", {},
        h("b", { text: collection.name || "未命名合集" }),
        h("span", { text: `${(collection.items || []).length} 个视频` })),
      remove,
      items));
  }
  const cacheBox = h("section", { class: "manage-card" }, h("h2", { text: "转写缓存和下载文件" }));
  if (!videos.length) cacheBox.append(h("p", { class: "muted", text: "还没有缓存" }));
  for (const video of videos) {
    cacheBox.append(h("div", { class: "manage-row" },
      h("div", {},
        h("b", { text: video.title || video.url }),
        h("span", { text: [video.author, video.url].filter(Boolean).join(" · ") })),
      purgeButton(video.url)));
  }
  document.querySelector("#manage").replaceChildren(h("div", { class: "manage" },
    h("div", { class: "manage-wrap" },
      h("header", { class: "manage-head" },
        h("h1", { text: "管理" }),
        h("a", { href: "/", text: "返回转写" })),
      collectionBox,
      cacheBox)));
}

function purgeButton(url) {
  const button = h("button", { class: "ghost danger", type: "button", text: "删除缓存和文件" });
  button.addEventListener("click", async () => {
    if (!confirm("删除这条视频的转写缓存和本机下载文件？")) return;
    button.disabled = true;
    try {
      await api("/api/v1/videos/forget", {
        method: "POST",
        body: JSON.stringify({ urls: [url] }),
      });
      await paintDesk();
    } catch (error) {
      button.disabled = false;
      alert(error.message);
    }
  });
  return button;
}

async function boot() {
  try {
    const res = await fetch("/api/v1/session", { credentials: "same-origin" });
    if (res.status === 401) {
      paintLock("");
      return;
    }
  } catch {
    paintLock("连接失败");
    return;
  }
  await paintDesk();
}

boot();
