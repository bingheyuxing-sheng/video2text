# Video2Text Python 到 Rust 全面重构设计

## 1. 文档状态

- 状态：已获用户确认，等待实施前审阅
- 日期：2026-12-11
- 项目根目录：`/home/bhyx/blbl/video2text`
- 目标：用 Rust 全面替换现有 Python 后端，最终删除 Python 后端和 Python 运行依赖

## 2. 目标与边界

### 2.1 目标

Rust 版本必须保留现有产品能力：

- 视频链接规范化与平台识别
- Bilibili 视频信息和字幕获取
- 无字幕时的云端 Whisper 转写
- 无 API Key 时基于 whisper.cpp 的本地转写
- AI 总结、章节、翻译、润色、校对、高光、问答和文章改写
- SQLite 内容缓存、功能缓存和合集知识库
- 合集 CRUD、批量总结和合集问答
- 视频/音频下载
- 章节截图
- SSE 流式进度和模型输出
- 当前静态网页的主要交互和功能

Rust 服务完成切换后，应用能够在当前本机环境独立运行，不依赖 Python 解释器或 Python 包。

### 2.2 明确边界

- 只迁移后端实现；现有 `static/index.html`、`static/style.css` 和页面视觉结构保留。
- 允许修改 `static/app.js` 以适配重新设计的 API，但不减少现有用户功能。
- API 不要求与 FastAPI 旧路由、请求字段或 SSE 事件名称兼容；Rust API 使用明确的 `/api/v1` 版本协议。
- 现有 SQLite 数据必须无损读取并继续可用；不得因重构丢失字幕、总结、章节、功能缓存或合集数据。
- 本机 Linux 环境是首发目标，不为 Windows、macOS 或桌面打包增加额外范围。
- 允许并明确依赖外部可执行工具 `yt-dlp`、`ffmpeg`、`ffprobe` 和 `whisper-cli`；Rust 负责编排、参数传递、超时、日志和错误转换。
- 不保留 Python 作为运行时回退方案。迁移期间可用旧版本做行为对照，但最终交付中移除 Python 后端。

## 3. 当前基线

当前项目是 FastAPI + 原生 JavaScript 应用。关键基线如下：

- Python 入口：`app.py`
- 视频解析与 ASR：`core/extractor.py`
- LLM：`core/llm.py`
- 总结与章节：`core/summarizer.py`
- 其他 AI 能力：`core/features.py`
- 合集服务：`core/collections.py`
- SQLite：`core/store.py`
- 下载：`core/downloader.py`
- 截图：`core/shots.py`
- 参考站接口：`core/source_api.py`
- 前端：`static/`
- 现有数据库：`cache.db`

当前仓库在重构开始前已有一处未提交的 `core/llm.py` 修改，内容涉及免费 LLM 通道的串行化和限流。迁移时将该行为作为基线纳入 Rust 测试，不覆盖或丢失这项已有改进。

## 4. 总体架构

Rust 项目使用单一二进制服务，内部按 API、领域模型、业务服务、仓储和外部集成分层：

```text
src/
├── main.rs
├── app.rs
├── config.rs
├── error.rs
├── state.rs
├── api/
│   ├── mod.rs
│   ├── videos.rs
│   ├── ai.rs
│   ├── collections.rs
│   ├── downloads.rs
│   ├── screenshots.rs
│   └── health.rs
├── domain/
│   ├── mod.rs
│   ├── video.rs
│   ├── transcript.rs
│   ├── chapter.rs
│   ├── feature.rs
│   └── collection.rs
├── services/
│   ├── extractor.rs
│   ├── transcript.rs
│   ├── asr.rs
│   ├── llm.rs
│   ├── summarizer.rs
│   ├── features.rs
│   ├── collections.rs
│   ├── downloader.rs
│   └── screenshots.rs
├── repositories/
│   ├── content.rs
│   ├── feature.rs
│   └── collection.rs
└── integrations/
    ├── bibigpt.rs
    ├── bilibili.rs
    ├── ytdlp.rs
    ├── ffmpeg.rs
    ├── whisper_cpp.rs
    └── openai.rs
```

### 4.1 分层职责

- `api`：解析 HTTP 输入，调用服务，序列化 JSON/SSE/文件响应；不实现业务规则。
- `domain`：定义视频、字幕、章节、功能结果和合集等稳定数据结构。
- `services`：编排业务流程、缓存策略、任务生命周期和进度事件。
- `repositories`：封装 SQLite 查询、事务和现有表结构。
- `integrations`：封装 HTTP 外部服务及系统工具；不向 API 层泄露原始响应格式。
- `state`：持有配置、SQLite 连接池、HTTP 客户端、并发控制器和运行目录。
- `error`：将数据库、HTTP、工具、模型和输入错误映射到统一应用错误。

### 4.2 推荐技术栈

- Web：`axum`、`tokio`、`tower-http`
- 序列化：`serde`、`serde_json`
- 数据库：`sqlx` 的 SQLite 驱动和连接池
- HTTP：`reqwest`
- 错误：`thiserror`
- 日志：`tracing`、`tracing-subscriber`
- 标识符和 URL：`uuid`、`url`、`regex`
- 异步流：`futures-util`、`tokio-stream`
- 哈希/变体键：使用稳定的 SHA-256 截断值，不再依赖实现细节不明确的字符串哈希

依赖版本以迁移时 crates.io 可用的稳定版本为准，并通过 `Cargo.lock` 固定。

## 5. 运行时状态与配置

`AppState` 至少包含：

- `Settings`
- SQLite 连接池
- 复用的 `reqwest::Client`
- LLM 免费通道的 `Semaphore`、最后请求时间和重试策略
- 视频级任务锁，防止同一 URL 的重复提取和重复转写
- 工具路径和临时目录配置
- 本地 ASR 并发限制
- 运行时下载和截图目录

配置读取顺序保持现有约定：环境变量、项目根目录 `.env`、内置默认值。配置字段保留以下含义：

- OpenAI 兼容服务的 Base URL、API Key、模型
- Bilibili Cookie
- ASR 模型路径、ASR worker 数量
- SQLite 路径
- 服务监听地址和端口
- `yt-dlp`、`ffmpeg`、`ffprobe`、`whisper-cli` 的可执行文件路径
- 下载、截图和临时文件目录

请求级 AI 配置只在当前请求内存中使用，不写入 SQLite、不写日志。Cookie、API Key 和完整授权头不得出现在日志、错误响应或 SSE 数据中。

## 6. API 设计

所有新接口挂载在 `/api/v1`。静态页面仍由 `/` 和 `/static` 提供。长任务统一返回 `text/event-stream`，短查询返回 JSON。

### 6.1 视频与文字稿

```text
POST /api/v1/videos/resolve
POST /api/v1/videos/transcript
```

`resolve` 只负责 URL 规范化、平台识别和视频元信息获取；`transcript` 负责缓存查询、字幕获取、云端 ASR、本地 ASR、持久化和流式进度。

文字稿事件采用统一格式：

```text
event: progress
data: {"taskId":"...","percent":35,"message":"...","eta":12.5}

event: meta
data: {"taskId":"...","content":{...},"subtitleCount":120}

event: transcript
data: {"taskId":"...","subtitles":[...]}

event: done
data: {"taskId":"...","contentUrl":"..."}
```

字幕统一为：

```json
{"start": 12.30, "end": 18.70, "text": "字幕文本"}
```

错误事件统一为：

```text
event: error
data: {"taskId":"...","code":"ASR_UNAVAILABLE","message":"本地语音识别不可用","retryable":false}
```

### 6.2 AI 功能

```text
POST /api/v1/videos/analyze
POST /api/v1/videos/chapters
POST /api/v1/videos/translate
POST /api/v1/videos/polish
POST /api/v1/videos/proofread
POST /api/v1/videos/highlights
POST /api/v1/videos/chat
POST /api/v1/videos/article
```

所有 AI 请求使用明确的 JSON 请求对象，至少包含规范化 URL 或内容标识、所需选项和可选的临时 AI 配置。流式文本统一使用：

```text
event: chunk
data: {"taskId":"...","text":"..."}

event: result
data: {"taskId":"...","value":{...}}

event: done
data: {"taskId":"..."}
```

需要结构化结果的能力（章节、翻译、高光、校对）必须先解析为领域结构，再发送 `result`，不能把未经校验的模型原始 JSON 直接当作成功结果。

### 6.3 下载和截图

```text
POST /api/v1/videos/download
POST /api/v1/videos/screenshots
```

下载接口返回任务事件，完成后返回服务内可访问的文件 URL；截图接口返回截图元数据和文件 URL。文件路径不能由用户输入直接拼接，必须由服务根据规范化视频 ID 生成并限制在配置的输出目录内。

### 6.4 合集

```text
GET    /api/v1/collections
POST   /api/v1/collections
GET    /api/v1/collections/{id}
DELETE /api/v1/collections/{id}
POST   /api/v1/collections/{id}/items
DELETE /api/v1/collections/{id}/items/{url-encoded-url}
POST   /api/v1/collections/{id}/summarize
POST   /api/v1/collections/{id}/chat
```

合集总结和问答沿用统一 SSE 事件格式。合集 CRUD 的字段含义与现有 UI 保持一致，包括 `id`、`name`、`summary`、`createdAt`、`updatedAt`、`items`、`itemCount` 和 `readyCount`。

### 6.5 健康检查

```text
GET /api/v1/health
```

健康响应区分：

- 服务是否可响应
- SQLite 是否可读写
- `yt-dlp`、`ffmpeg`、`ffprobe` 是否存在
- `whisper-cli` 是否存在
- ASR 模型路径是否可用
- 默认 LLM 是否已配置

缺少可选能力时健康检查返回明确状态，不把整个服务误报为不可用。

## 7. 视频解析与字幕流程

`ExtractorService` 按以下顺序工作：

1. 规范化用户输入，支持完整 URL、分享文案、短链和 BVID。
2. 展开已知短链，并识别 Bilibili、YouTube、抖音、小红书、播客等平台。
3. 对当前已实现的 Bilibili 业务查询 bibigpt.cn 公开接口。
4. 读取 bibigpt.cn 返回的章节、元信息和字幕。
5. 缺少字段时调用 Bilibili 官方接口，并完成 WBI 参数计算。
6. 仍无标题或字幕时调用 `yt-dlp` 作为平台解析和字幕兜底。
7. 只在没有字幕时进入 ASR 流程。
8. 归一化字幕、合并相邻片段、排序并清洗空文本。
9. 写入 `contents`，随后通过 SSE 返回结果。

每一层集成必须保留可诊断的内部错误原因；对用户只暴露稳定的错误代码和可执行提示。网络短暂失败可按集成层策略重试，业务上明确不支持的平台不得无限重试。

## 8. ASR 设计

Rust 统一定义 `AsrProvider` 抽象，包含云端和本地两个实现：

```text
AsrProvider
├── RemoteWhisper
└── WhisperCpp
```

### 8.1 云端优先策略

- 配置云端转写能力时先尝试云端 Whisper。
- 云端没有配置、请求失败或返回不可用结果时转入本地 whisper.cpp。
- 云端和本地都失败时返回包含两个阶段原因的结构化错误，不静默返回空字幕。

### 8.2 whisper.cpp

首版使用 `whisper-cli` 子进程封装，不把 Python 作为后备。Rust 负责：

- 检查可执行文件和模型路径
- 使用 `yt-dlp` 获取音频
- 使用 `ffmpeg` 转换为 16kHz、单声道 WAV
- 通过 `tokio::process::Command` 传递参数，不经过 shell 拼接
- 设置超时、取消和输出大小限制
- 解析 whisper.cpp 的 JSON 或可配置文本输出
- 将分片结果转换为统一字幕结构
- 清理临时音频、WAV 和中间 JSON

稳定完成命令行版本并建立基准后，是否使用 FFI 替换为嵌入式库不属于首版必需项；首版验收以无 Python 的本地 ASR 可用为准。

## 9. LLM 与 AI 特性

`LlmService` 统一支持 OpenAI 兼容 Chat Completions、Pollinations 和 Ollama 兼容端点：

- 统一消息、模型、温度和流式协议
- 支持请求级 Base URL、模型和 API Key
- 解析 SSE `data:` 行和 `[DONE]`
- 对 429、500、502、503、504 及网络超时按有限次数重试
- 免费通道使用全局串行锁和最小间隔，保持现有防 429 行为
- 限制请求文本长度，免费通道和普通通道使用不同上限
- 不记录密钥、完整请求头和可能含 Cookie 的请求内容

`SummarizerService` 和 `FeatureService` 负责提示词、上下文截断、章节兜底、结构化 JSON 解析和时间点校正。模型输出失败时：

- 章节可使用按时长均分的确定性兜底
- 结构化功能返回明确失败事件，不把部分损坏 JSON 写入缓存
- 纯文本流保留已生成内容，并在结尾发送错误状态

## 10. SQLite 无损兼容

Rust 首版直接兼容当前 `core/store.py` 创建的表：

```sql
contents(
  url TEXT PRIMARY KEY,
  content TEXT NOT NULL,
  summary TEXT DEFAULT '',
  chapters TEXT DEFAULT '[]',
  updated_at REAL NOT NULL
)

features(
  url TEXT NOT NULL,
  kind TEXT NOT NULL,
  key TEXT NOT NULL,
  value TEXT NOT NULL,
  updated_at REAL NOT NULL,
  PRIMARY KEY (url, kind, key)
)

collections(
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  summary TEXT DEFAULT '',
  created_at REAL NOT NULL,
  updated_at REAL NOT NULL
)

collection_items(
  collection_id TEXT NOT NULL,
  url TEXT NOT NULL,
  title TEXT DEFAULT '',
  author TEXT DEFAULT '',
  cover TEXT DEFAULT '',
  duration INTEGER DEFAULT 0,
  summary TEXT DEFAULT '',
  status TEXT DEFAULT 'pending',
  error TEXT DEFAULT '',
  added_at REAL NOT NULL,
  updated_at REAL NOT NULL,
  PRIMARY KEY (collection_id, url)
)
```

启动时执行幂等的 `CREATE TABLE IF NOT EXISTS`，不删除、不重命名、不改变现有列语义。需要新增能力时只允许追加版本化迁移，并在迁移前后做备份和结构校验。旧库中的 JSON 字符串必须按现有字段语义读取，旧记录和 Rust 新写入记录都要能被页面使用。

仓储层必须覆盖：

- 内容读取、保存和清理
- 功能读取、保存和清理
- 合集列表、创建、读取、删除
- 合集视频添加、去重、移除和状态更新
- 合集总结保存

事务边界保持单次业务写入原子化；不使用进程内全局互斥锁代替数据库事务。

## 11. 外部工具与资源管理

所有外部命令通过结构化参数调用，禁止将用户 URL、Cookie 或文件名拼接进 shell 命令字符串。

- `yt-dlp`：视频信息、字幕和音频/媒体下载
- `ffmpeg`：音频格式转换、媒体合并、截图
- `ffprobe`：时长和媒体信息探测
- `whisper-cli`：本地 ASR

每个命令调用都必须设置：

- 工作目录
- 超时
- stdout/stderr 收集上限
- 退出码检查
- 可读的内部诊断信息
- 中断后的临时文件清理

下载和截图目录继续位于静态目录下的受控子目录，但路径由 Rust 生成并限制在根目录内。后续可增加清理策略，但不以本次重构新增后台清理服务为前置条件。

## 12. 错误、日志和安全边界

统一错误枚举至少包括：

```text
InvalidInput
UnsupportedPlatform
NotFound
ExternalService
ToolExecution
Database
Model
Llm
Timeout
Internal
```

HTTP 映射：

- 输入错误：400
- 资源不存在：404
- 外部服务返回失败：502
- 本地工具或模型不可用：503
- 超时：504
- 未分类内部错误：500

日志使用结构化 `tracing`，记录请求 ID、任务 ID、平台、阶段、耗时和错误分类，不记录 API Key、Cookie、Authorization 头或完整字幕正文。对外错误信息不泄露本地路径和命令行中的秘密。

Cookie 处理按平台分离：Bilibili Cookie 作为 HTTP Header 使用；需要 Netscape 文件的工具调用生成临时文件时使用目标域名和最小生命周期，不沿用当前实现中把所有 Cookie 写成 `.douyin.com` 的做法。

## 13. 前端迁移

保留现有页面结构和样式，集中修改 `static/app.js`：

1. 将旧 `/api/*` 调用替换为 `/api/v1/*`。
2. 统一封装 JSON 请求和 SSE 请求。
3. 根据新的 `progress`、`meta`、`transcript`、`chunk`、`result`、`done`、`error` 事件更新现有状态。
4. 保持字幕编辑、播放器跳转、导出、合集操作和所有 AI 功能的用户流程。
5. 对新错误代码显示可执行提示，并保持请求失败后页面可继续操作。

不在 Rust 迁移中引入新的前端框架，也不改变视觉设计，除非现有 API 重设计确实要求调整数据绑定。

## 14. 分阶段迁移计划

### 阶段 0：基线与夹具

- 固定现有 Python 版本的 API 输入、输出、SSE 事件和 SQLite 行为样本。
- 为 URL、字幕、章节、合集和 LLM 解析建立 Rust 可复用测试夹具。
- 记录当前未提交 `core/llm.py` 修改对应的免费通道限流行为。

完成条件：测试夹具能够在不访问真实外部服务的情况下描述主要行为。

### 阶段 1：Rust 服务骨架

- 建立 Cargo 项目和模块目录。
- 实现配置、日志、统一错误、AppState、静态文件服务和健康检查。
- 让 Rust 服务可以独立启动。

完成条件：`cargo check`、健康检查和静态首页访问通过。

### 阶段 2：SQLite 仓储

- 实现现有四张表的幂等初始化。
- 实现内容、功能和合集仓储。
- 使用真实旧 `cache.db` 的复制品验证读取。

完成条件：旧字幕、章节、总结、功能缓存和合集数据均可读取，仓储测试通过。

### 阶段 3：视频解析与转写

- 实现 URL 规范化、平台识别和 bibigpt.cn 客户端。
- 实现 Bilibili API、WBI 参数、字幕归一化和 yt-dlp 集成。
- 实现云端 ASR 和 whisper.cpp 本地 ASR。
- 实现 transcript SSE。

完成条件：固定外部响应夹具可驱动完整转写流程；本机存在工具和模型时能完成无 Python 本地 ASR。

### 阶段 4：LLM 与全部 AI 能力

- 实现 OpenAI 兼容流式客户端、重试和免费通道限流。
- 迁移总结、章节、翻译、润色、校对、高光、问答和文章。
- 实现结构化结果校验和确定性兜底。

完成条件：所有 AI API 的 mock 集成测试和前端 SSE 流程通过。

### 阶段 5：合集、下载和截图

- 接入合集 API 和批量任务。
- 接入下载、ffmpeg 合并和截图。
- 验证输出文件 URL、路径隔离和清理。

完成条件：合集全流程、下载和章节截图在本机可用。

### 阶段 6：前端切换与对照

- 修改 `static/app.js` 使用新 API。
- 运行旧 Python 和新 Rust 的固定夹具对照，不要求文本模型随机输出完全相同，但要求结构、状态和错误分类符合协议。
- 完成端到端冒烟测试。

完成条件：用户从页面完成视频转文字、AI 处理、合集、下载和截图，不再访问旧 Python 服务。

### 阶段 7：最终切换与清理

- 将 Rust 作为唯一启动入口。
- 更新 README、环境示例和忽略规则。
- 删除 `app.py`、`core/*.py`、Python 测试和 `requirements.txt`，只保留必要的 Rust 测试夹具。
- 确认构建、测试、启动和数据库升级流程不需要 Python。

完成条件：干净环境仅安装 Rust 构建产物及外部工具即可运行，仓库中没有作为运行后端的 Python 代码或依赖。

## 15. 测试与验收标准

### 15.1 自动化测试

必须覆盖：

- URL 清洗、短链和 BVID
- 平台识别
- bibigpt.cn、Bilibili、VTT、JSON3 和 yt-dlp 响应解析
- 字幕排序、合并和空文本清洗
- 章节解析、覆盖率检查和等分兜底
- SQLite 旧库读取、写入、去重和事务
- 合集 CRUD、项目状态和总结缓存
- LLM SSE 解析、`[DONE]`、重试和限流
- whisper.cpp 输出解析和工具失败
- API JSON、SSE 事件顺序和错误码
- 文件输出路径约束

### 15.2 本机验证

迁移完成前必须执行并记录：

```bash
cargo fmt --check
cargo check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo run
```

服务启动后验证：

- `/api/v1/health`
- 首页和静态资源
- 一条已有字幕的视频
- 一条需要 ASR 的视频或固定本地 ASR 夹具
- 至少一个 AI 流式能力
- 合集创建、加入视频、总结和问答
- 下载和截图
- 重启后从 SQLite 恢复数据

### 15.3 完成判定

只有同时满足以下条件才算完成：

1. Rust 是唯一后端运行入口。
2. 全部现有用户功能均可从页面操作。
3. 旧 SQLite 数据无损可读，新数据可正常写入。
4. 本地 ASR 不依赖 Python，并由 whisper.cpp 完成。
5. yt-dlp、ffmpeg、ffprobe 的失败有可诊断错误。
6. 自动化测试和本机冒烟测试全部通过。
7. Python 后端、Python 依赖和旧 API 调用已从最终运行路径移除。
8. 文档中的启动、配置和依赖说明与实际 Rust 项目一致。

## 16. 不纳入首版的事项

以下事项不阻塞首版交付：

- Windows、macOS 和桌面安装包
- 将 whisper.cpp 从命令行封装改成 Rust FFI 内嵌库
- 多进程分布式任务队列
- 用户登录、权限系统和公网多租户部署
- 新增业务功能或新的前端视觉设计
- 自动清理历史下载文件和模型的后台调度器
