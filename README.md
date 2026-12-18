# 视频链接转文字

核心能力：**粘贴视频链接 → 逐句文字稿（带时间戳）→ 复制 / 导出 TXT / 导出 SRT**，并在此基础上提供 AI 总结、章节总结、思维导图、双语字幕、视频对话和文章改写。

目前 UI 面向哔哩哔哩（bilibili.com / b23.tv），无字幕时自动本地语音转写；其他平台链接会提示暂不支持。

## 功能

- **文字稿**：官方/AI 字幕优先，秒出逐句结果；没有字幕时走云端 Whisper 或本地 whisper.cpp 转写，进度与预计剩余时间实时上报。
- **AI 总结**：支持标准总结、精简要点、详细笔记、学术摘要、小红书笔记、口播文案和自定义模板；可设置输出语言、详细度、Emoji、时间戳与额外要求，结果按设置组合缓存。
- **章节总结**：时间线模式复用平台章节，主题模式按主题重新划分；支持输入聚焦主题（如「原理, 训练方法, 社会影响」），逐章生成摘要与全片总览。
- **思维导图**：从 AI 总结自动生成可交互 SVG；点击有子节点的节点可折叠，点击时间点可跳转播放器，支持缩放、拖拽和导出 SVG。
- **双语字幕**：选择目标语言后分批翻译，结果边翻译边回填，可切换「仅显示译文」，导出双语 SRT。
- **AI 润色**：把逐句口播稿合并成段落并润色成可读文字，支持逐字稿 / AI 润色切换、搜索、复制和导出 TXT/SRT。
- **AI 校对**：逐条修正语音识别造成的错别字、同音字、断句和标点，保留时间戳，可一键恢复原文。
- **手动字幕编辑**：切换编辑模式后可直接点句子修改，失焦自动保存到浏览器，刷新后保留。
- **视频 / 音频下载**：下载 B 站视频画面与音频，服务端用 ffmpeg 合并为 MP4；也可单独导出 M4A 音频。
- **高光笔记**：从字幕中挑选 8-12 个高光片段，生成标题、原句引用和点评，点击跳转播放，可导出 Markdown。
- **合集 / 知识库**：创建合集、把当前视频加入合集、批量生成各视频总结、生成跨视频的合集总览，并支持基于合集内容的问答与 Markdown 导出。
- **章节截图**：按章节时间点从 B 站视频流抓取画面，显示为章节缩略图，点击查看大图。
- **AI 对话**：只基于当前视频字幕回答，引用字幕时标注 `[mm:ss]`；对话历史保存在当前页面。
- **文章改写**：把字幕改写成带标题、导语、小节和结论的 Markdown 文章，可复制或导出 MD。
- **本地缓存**：文字稿、总结、章节、翻译、文章落 sqlite；同一视频第二次访问秒开。

## 快速开始

后端为单一 Rust 二进制（axum + tokio + sqlx），依赖系统工具 `yt-dlp`、`ffmpeg`、`ffprobe`；本地语音转写另需 `bin/whisper-cli` 与 `models/ggml-*.bin`（见「限制」一节的安装示例）。

```bash
cd video2text
cp .env.example .env   # 可选：模型 Key、B站 Cookie
cargo build --release
./target/release/video2text
```

开发模式：`cargo run`。打开 http://127.0.0.1:8000 ，也支持 `?url=<视频链接>` 自动提取。

监听 `0.0.0.0` 时，提取、总结和下载对访问者开放。合集只属于当前这一页，刷新后清空，别的电脑看不到。模型配置保存在浏览器里，刷新还在。清空转写缓存和下载文件在 `/manage`，需要管理口令：设置 `APP_TOKEN`，或在首次启动后查看 `data/app.token`。只在 `127.0.0.1` 监听且没有 `APP_TOKEN` 时，打开 `/manage` 也不需要口令。页面里填写的模型地址必须是公网 https；本机模型写在 `.env` 的 `OPENAI_BASE_URL`。

> **部署定位（单用户自托管）**：本服务按单用户自托管设计。`static/downloads`、`static/shots` 下的下载文件与截图可通过 `/static/...` 直接访问，转写与总结缓存为所有访客共享；合集已按浏览器空间（`X-Space`）隔离。默认已启用按客户端限流（`RATE_LIMIT_PER_MINUTE`）、CSP 等安全响应头、错误细节脱敏、出站地址解析校验与并发闸门排队超时。若需要暴露到公网，请在反向代理层增加访问控制并设置 `TRUST_PROXY=1`，同时按需调低限流阈值与磁盘上限。

右上角齿轮可配置任意 OpenAI 兼容模型（接口地址 / API Key / 模型名）。配置只保存在浏览器 `localStorage`，生成内容时随请求临时传给本地服务使用，不写入服务器、不落盘；也可以继续用 `.env` 配置全局默认模型。

总结模板设置保存在浏览器 `video2text.summary.options`，文字稿与各功能结果缓存在本地 sqlite。

## 磁盘治理

服务启动时会自动回收一次 `static/downloads` 与 Chrome profile（`DY_PROFILE`，默认 `data/dy-chrome-profile`），之后按间隔定期回收；`/manage` 的原手动清理入口（按视频删除缓存和文件、删除合集时清理）保持不变，可继续随时使用。

策略通过环境变量或项目根 `.env` 调整，默认值如下：

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `DISK_DOWNLOADS_TTL_HOURS` | `168`（7 天） | `static/downloads` 顶层视频/批次目录超过该时间未更新即清理 |
| `DISK_DOWNLOADS_MAX_MB` | `2048`（2 GiB） | 下载目录总量上限；超限时先删最旧条目，直到不超过上限 |
| `DISK_PROFILE_TTL_HOURS` | `336`（14 天） | Chrome profile 整体超过该时间无任何文件更新则整体回收（浏览器下次会自动重建）；活跃时仅清理过期缓存文件 |
| `DISK_PROFILE_MAX_MB` | `512` | Chrome profile 总量上限；超限时按最旧优先淘汰缓存文件，保留 Cookie/登录数据与配置，极端情况下才整体回收 |
| `DISK_CLEANUP_INTERVAL_MINUTES` | `60` | 后台周期回收间隔（分钟）；`0` 表示只在启动时回收一次 |
| `CACHE_TTL_DAYS` | `30` | sqlite 中 `contents` / `features` 过期清理天数；`0` 表示不按时间清理 |

时间按条目内最新文件修改时间计算；配置为 `0` 表示禁用该项 TTL 或上限限制。Chrome profile 正在被运行中的浏览器占用时，不会整体删除；回收结果会写入日志（`磁盘回收完成`）。下载目录达到 `DISK_DOWNLOADS_MAX_MB` 时会直接拒绝新的下载（返回明确提示），避免在后台回收周期之外把磁盘写满；缓存过期清理在启动时和每轮后台周期任务里执行。

### 限流与反向代理

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| `RATE_LIMIT_PER_MINUTE` | `60` | 每个客户端每分钟调用高成本接口（解析/转写/总结/翻译/下载/截图/合集写入与总结）的次数上限；`0` 表示不限 |
| `TRUST_PROXY` | `0` | 设为 `1` 时信任 `X-Forwarded-For` / `X-Real-IP` 识别真实客户端 IP，并在 `X-Forwarded-Proto=https` 时给管理会话 Cookie 加 `Secure` |

超出限流返回 `429` 与 `Retry-After`；下载、语音识别、模型调用排队都有超时，队列长时间繁忙时快速返回明确错误，不会无限挂起连接。登录失败限流按客户端 IP 统计并自动清理过期记录。

## 本地接口

| 接口 | 说明 |
| --- | --- |
| `POST /api/v1/videos/transcript` | 文字稿 SSE：`stage` / `progress` / `meta` / `transcript` / `done` / `error` |
| `POST /api/v1/videos/analyze` | AI 总结 SSE：`delta` / `summary` / `chapters` / `done`，支持 `options` 模板设置 |
| `POST /api/v1/videos/chapters` | 章节总结 SSE：`result` 含总览与逐章摘要，支持 `mode=timeline|thematic`、`focusTopics` |
| `POST /api/v1/videos/translate` | 双语字幕 SSE：`progress` / `translated`（分批回填）/ `done`，支持 `lang` |
| `POST /api/v1/videos/polish` | 文字稿润色 SSE：`result` 返回 `{paragraphs:[{start,end,text,polished}]}` |
| `POST /api/v1/videos/proofread` | 字幕校对 SSE：`result` 返回 `{lines:[{start,end,text}]}` |
| `POST /api/v1/videos/highlights` | 高光笔记 SSE：`result` 返回 `{title,highlights:[{start,end,title,quote,comment}]}` |
| `POST /api/v1/videos/screenshots` | 章节截图 SSE：`result` 返回 `{screenshots:[{success,timestamp,url}]}`，图片存放在 `static/shots/` |
| `POST /api/v1/videos/download` | 视频/音频下载 SSE：`progress` / `result`（`{url,filename,size}`）/ `done`，文件存放在 `static/downloads/` |
| `GET /api/v1/collections` | 合集列表（含视频数、已总结数） |
| `POST /api/v1/collections` | 新建合集 `{name}` |
| `GET /api/v1/collections/{id}` | 合集详情与视频列表 |
| `POST /api/v1/collections/{id}/items` | 加入当前视频 `{url}` |
| `DELETE /api/v1/collections/{id}/items` | 移除视频 `{url}` |
| `POST /api/v1/collections/{id}/summarize` | 批量总结 + 聚合总结 SSE：`stage` / `progress` / `item` / `delta` / `summary` / `done` |
| `POST /api/v1/collections/{id}/chat` | 合集问答 SSE：`delta` / `done` |
| `POST /api/v1/videos/chat` | 视频对话 SSE：`delta` / `done`，请求体带 `messages` |
| `POST /api/v1/videos/article` | 文章改写 SSE：`delta` / `done` |
| `GET /api/v1/health` | 当前模型与免费通道状态 |

## 测试

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

覆盖内容：

- `tests/behavior.rs`：以 `tests/fixtures/behavior.json`（从旧 Python 版运行时导出的行为夹具）为基准，断言 URL 规范化、总结选项清洗与变体键、章节解析与等分兜底、字幕解析/合并、平台识别、文稿截断、LLM 配置合并等纯逻辑逐字一致。
- `tests/store_repo.rs`：内容/功能缓存读写、合集 CRUD 形状对齐、空间隔离、旧版数据库（无 `owner` / 无版本表）的迁移与兼容验证（测试内自建旧库，不再依赖本地 `cache.db`）。
- `tests/router.rs`：路由级集成测试：管理口令 guard（Bearer / Cookie，含畸形 Cookie 片段）、会话 Cookie 的 `HttpOnly`/`SameSite=Strict`/`Secure` 标记、高成本接口每客户端限流与 `Retry-After`、安全响应头与健康检查脱敏、合集按 `X-Space` 隔离及 SSE 错误事件流。
- `tests/llm_stream.rs`：用本地 mock HTTP 服务验证 LLM 流式客户端：429/5xx 退避重试后成功、持续失败返回明确错误、空完成（仅有 `[DONE]`）在重试耗尽后报错而非静默成功。
- 其余单测覆盖：磁盘/缓存治理与 mtime 注入测试、netguard DNS 解析过滤、SSE 解析、配置解析、登录限流、特征缩放与 Prompt 逻辑等。

## 参考站点逆向

### 参考站（tRPC 接口图谱）

Next.js + tRPC + superjson，请求格式：

```
GET  /api/trpc/<procedure>?batch=1&input={"0":{"json":<入参>}}
POST /api/trpc/<procedure>?batch=1   body: {"0":{"json":<入参>}}
```

返回结果在 `result.data.json`，错误在 `error.json`；登录态通过 `apiToken` 查询参数或 Cookie 传递。

**匿名可用的公开接口**（实测）：

- `content.info`：`{url|contentId, notIncludeSubtitles}`，返回标题、封面、作者、时长、`subtitleUrl`、`playUrl`、平台原生 `chapters`；`notIncludeSubtitles=false` 时还返回 `subtitlesArray`。
- `content.cachedSubtitles`：`{url|contentId}`，返回已收录视频的完整字幕 `{startTime,end,text,index}`。
- `video.cachedSummary`：`{videoUrl, summarySetting}`，返回站内已有总结；不同 `outputLanguage` 可能命中不同缓存。
- `video.cachedChapterSummary`：`{url, duration}`，返回平台章节 `{from,to,content}`。
- `video.chapterSummary`：`{url|contentId, outputLanguage, summaryType:'timeline'|'thematic', focusTopics?}`，返回 `{summary, chapterSummary, chapters:[{start,end,title,summary,contents}]}`；已收录视频可匿名调用。
- `video.fileUrl`（mutation）：`{url}`，返回 `videoFileUrl`（B站 DASH 视频流地址）。

**需要登录的接口**（匿名返回 `401 UNAUTHORIZED`）：

`video.detail`、`video.summaryBySetting`、`video.express`、`video.polishText`、`video.getPolishedTexts`、`video.screenshot`、`video.savePolishedTranslation`、`video.clearPolishedTextTranslations`、`subtitle.*`（校对/翻译/说话人/编辑/保存）、`tool.translateSubtitles`、`tool.translateText`、`contentPipeline.*`（fetch/observe/pushDocument/pushSubtitles/readSubtitles/summarize/transcribe）、`content.transcribeAudioUrlSubmit`、`content.subtitlesTaskStatus`、`content.uploadLocalSubtitles`、`highlights.*`、`share.*`、`user.*`、`userNote.*`、`payment.*`。

**其余核心接口的请求/响应形态（登录后才可调用）**：

- `video.polishText`：`{text,title,author,url,startTime,endTime,keywords,forceRegenerate}`，返回润色后的字符串（也可能是流式可迭代结果）；`video.getPolishedTexts {url}` 返回 `[{startTime,endTime,polishedText}]`。
- `subtitle.proofreadSubtitles`：`{subtitles, model?, customRules?}`，返回 JSONL 流，事件为 `{type:"progress",data,progress}` 和 `{type:"complete",data:[subtitle...]}`；校对结果通过 `subtitle.saveSubtitles` 保存。
- `video.screenshot`：`{url,timestamps,playUrl}`，返回 `{screenshots:[{success,timestamp,screenshotUrl,filename,error}]}`。
- `highlights.generateHighlightTopics`：`{contentKey,model,outputLanguage}`，返回 `{topics,duration,cacheHit}`；`highlights.getHighlights {contentKey}` 返回 `{scope,section_id,highlight_id,highlight_text,start_meta,end_meta,comment}` 数组；`upsertHighlight` 写入打点。
- `share.*`（合集/知识库）：`addItemsToCollection`、`getCollectionDetails`、`getCollectionSummaryStatus`、`regenerateAggregatedSummary`、`generateCollectionQuestions`、`getCollectionChatHistory`、`updateCollectionDetails`、`removeCollectionItem` 等，均需要登录。本项目在本地 sqlite 中实现合集、批量总结、聚合总结和合集问答。
- `video.fileUrl`：`{url}`，返回 `videoFileUrl`。注意旧视频的地址可能已过期，本项目截图/下载改用 B 站官方 `playurl` 接口实时取流。
- `subtitle.editSubtitle`：`{contentId,subtitleIndex,newText,languageCode,keepWords}`；`subtitle.saveSubtitles`：`{contentId,languageCode,subtitles}`。本项目为本地实现，修改保存在浏览器 `localStorage`。
- 下载：参考站桌面端通过 yt-dlp 下载，网页端受浏览器网络/性能限制；本项目在服务端用 B 站 DASH 流 + ffmpeg 合并，输出 720p 以内 MP4。

**非 tRPC 接口**：`/api/chat/elements`、`/api/chat/contentActions`、`/api/chat/collection`、`/api/chat/editor`、`/api/v1/summarize*` 等同样需要登录。

逆向结论：公开接口只能复用**已收录视频**的字幕/总结/章节；新视频的总结、翻译、对话、改写等 AI 能力需要登录与额度。因此本项目只复用公开数据，AI 能力全部本地实现，不依赖参考站登录态。

### nowtext.ai/link-to-text（视频链接转文字）

Nuxt 前端，接口在 `https://api.nowtext.ai`，请求/响应都用 AES-GCM 加密：

- 密钥：`k5l6vIpD59MvGFR+gC5KDSH6NdVERt7h`（取配置字符串前 32 字节，作为 AES-256-GCM 原始 key）。
- 报文格式：`12 字节随机 IV + AES-GCM 密文`，整体作为 `application/octet-stream` 发送；响应同格式。
- 必需请求头：`vid2: djI6MTIxOk9wRGhzZ3VVaUlFYVN2YVpobGZFdld2TjE0ajdxU3d5ZlRTaTY5ekgtaWM`、`Content-Locale`，登录后加 `Authorization: Bearer <token>`。
- 提交任务：`POST /asr/task`，明文入参：

```json
{"sourceType":"link","sourceUrl":"<视频链接>","language":"zh","speakerRecognition":false}
```

- 返回任务 `{id,status,...}`，之后查询任务详情拿逐句结果；上传文件走 `/asr/upload/check` → `/asr/upload` → `/asr/task`。
- 匿名调用会返回 `{"errorCode":"need-login"}`，实际使用需要登录态。

## 结构

```
src/main.rs            服务入口：配置、日志、AppState、路由
src/config.rs          运行配置（环境变量 → .env → 默认值）
src/api/               HTTP 层：videos / ai / collections / media / health / ratelimit（SSE、安全头、限流）
src/domain/            纯逻辑：URL 规范化、字幕解析、章节兜底、参数清洗
src/services/          业务编排：extractor / asr / llm / summarizer / features{chapters,translate,polish,highlights,proofread,chat} / collections / downloader / screenshots / disk_governor
src/repositories/      sqlite 仓储：内容 + 总结/章节/翻译/文章 + 合集（带版本号迁移）
src/integrations/      外部集成：参考站 tRPC、B 站官方接口（WBI）、yt-dlp/ffmpeg、抖音无头浏览器 CDP
static/                原生前端：播放器、文字稿、总结、章节、导图、双语、对话、文章（公共工具在 static/js/core.js）
```

## 文字稿流程

1. `POST /api/v1/videos/transcript` → 解析元信息（封面/作者/时长）。
2. 优先取平台字幕：参考站已收录视频的 `subtitleUrl` 或 `content.cachedSubtitles`，或配置 `BILIBILI_COOKIE` 后的 B 站官方字幕。
3. 没有字幕 → yt-dlp/B 站 DASH 下载音频 → ffmpeg 转 16k wav → whisper-cli 本地转写（VAD 跳过音乐静音、简体输出、自动按标点切成逐句短句）；配置 `OPENAI_API_KEY` 时优先云端 Whisper。
4. 结果按句返回（`start/end/text`），前端按行渲染，点击句子跳转播放，可复制、导出 TXT/SRT。
5. 内容写入 sqlite，第二次访问秒开。

## 限制

- 免费 LLM 通道单次请求约 1.6 万字符，且同一 IP 一次只处理一个请求；本项目会按预算截取/分批（总结约 1.1 万字符，翻译每批 100 条且按字符预算切分），长视频建议配置 `OPENAI_API_KEY` 获得更完整、更稳定的结果。
- 免费通道较慢时翻译会分批回填并落盘；中断后再次点击「继续翻译」会从上次完成的位置续翻，不会重复消耗已完成的批次。
- B 站新视频的官方字幕需要登录 Cookie；不配置时依赖本地 ASR 或参考站已有缓存。
- 章节截图依赖 `ffmpeg` 和 B 站公开视频流；充电视频、地区限制视频或已删除视频可能取流失败，失败时该章节不显示缩略图。
- 下载默认选择 720p 以内的最高画质，文件缓存在 `static/downloads/<bvid>/`；长视频会占用较多磁盘，默认 7 天过期且总量不超过 2 GiB，策略见「磁盘治理」，也可在 `/manage` 手动清理。
- 手动字幕编辑仅保存在当前浏览器，不会写回参考站或 B 站；清理浏览器数据会丢失修改。
- 合集批量总结会优先复用参考站已收录视频的公开总结；没有缓存时才本地转写并调用模型，因此新视频较多时耗时较长。合集数据保存在本地 sqlite，不上传。
- 本地 ASR 使用 whisper.cpp：需要 `whisper-cli` 可执行文件（放在 `bin/whisper-cli` 或 PATH 中）、`models/ggml-*.bin` 语音模型（推荐 `ggml-small-q5_1.bin`，约 180MB），以及可选的 silero VAD 模型（`models/ggml-silero-v5.1.2.bin`，用于跳过音乐/静音、抑制重复幻觉）。`ASR_MODEL` 指定优先匹配的模型名，`WHISPER_CLI` / `WHISPER_VAD_MODEL` 可覆盖路径。缺少组件时健康检查会明确报告。

  安装示例：

  ```bash
  git clone --depth 1 https://github.com/ggerganov/whisper.cpp /tmp/whisper.cpp
  cmake -B /tmp/whisper.cpp/build -S /tmp/whisper.cpp -DCMAKE_BUILD_TYPE=Release
  cmake --build /tmp/whisper.cpp/build -j"$(nproc)" --target whisper-cli
  mkdir -p bin models && cp /tmp/whisper.cpp/build/bin/whisper-cli bin/
  curl -L -o models/ggml-small-q5_1.bin \
    https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin
  curl -L -o models/ggml-silero-v5.1.2.bin \
    https://hf-mirror.com/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin
  ```

  实测 16 核 CPU + `small-q5_1`：87 秒视频约 9 秒转完。whisper.cpp 的线程数超过物理核数会因超线程争抢慢数倍，程序内部已限制在 8 路以内。
