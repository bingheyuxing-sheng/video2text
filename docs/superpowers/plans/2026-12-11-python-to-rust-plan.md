# Python → Rust 重构实施计划

依据设计规范 `docs/superpowers/specs/2026-12-11-python-to-rust-design.md`。
目标：Rust 单二进制完全替换 FastAPI 后端，最终删除 Python 运行依赖。

## 阶段 0：行为夹具（Python 为真值源）

用一次性脚本从现有 Python 模块导出行为样本到 `tests/fixtures/behavior.json`，
Rust 单元测试直接断言这些样本，不访问外部服务：

- `normalize_url` / `_clean_url`：粘贴文案、短链、BV 号、中文标点等输入
- `clean_summary_options` + `summary_variant`（md5 前 10 位，键排序 JSON）
- `clean_language` / `clean_focus` / `clean_timestamps` / `clean_messages` / `clean_ai` / `clean_cookie`
- `summarizer.parse_chapters`（含分钟→秒换算、区间裁剪）
- `features.even_chapters`（等分兜底、标题截取、`…` 后缀）
- `features._json_payload`（围栏剥离、多候选 `{`/`[` 解析）
- `extractor._merge` / `_ts` / `_parse_json3` / `_parse_vtt`（字幕归一化）
- `source_api.bvid_of` / `platform_of`
- `store`：临时库跑合集 CRUD，导出返回 JSON 形状
- `llm`：`FREE_CHANNEL_MIN_INTERVAL=1.5`、`transcript_limit`（11000/48000）、`resolve` 合并规则

完成条件：`tests/fixtures/behavior.json` 覆盖以上全部行为，脚本删除后夹具仍在。

## 阶段 1：Rust 骨架

- `cargo init`（crate 名 `video2text`），依赖：axum/tokio/tower-http/serde/sqlx(reqwest)/thiserror/tracing/regex/md5/sha2/rand/url/percent-encoding/futures
- `config.rs`：env → `.env` → 默认值，字段与 `core/config.py` 对齐
- `error.rs`：统一错误枚举 + IntoResponse
- `state.rs`：AppState（Settings、SqlitePool、reqwest Client、免费通道信号量+最小间隔、任务锁表、目录）
- `api/health.rs`、静态服务（`/`、`/static`）
- 验收：`cargo check`、`cargo run` + `GET /api/v1/health`、首页可访问

## 阶段 2：SQLite 仓储

- `repositories/`：contents/features/collections/collection_items 四表幂等建表（与 store.py 完全一致）
- 内容/功能/合集全部读写函数，字段命名输出 camelCase（title/author/cover/duration/items/itemCount/readyCount/createdAt/updatedAt）
- 用 `cache.db` 副本做只读验证测试
- 验收：仓储测试通过，旧数据可读

## 阶段 3：解析与转写

- `integrations/bibigpt.rs`（GraphQL query 封装、contentInfo/cachedSummary/cachedSubtitles、短链展开）
- `integrations/bilibili.rs`（WBI 签名、view/playurl/subtitle）
- `services/extractor.rs`：URL 规范化 → 平台识别 → 远程缓存 → B 站原生 → yt-dlp 兜底 → 字幕归一化合并
- `services/asr.rs`：云端 Whisper + whisper.cpp 子进程（yt-dlp 取音频、ffmpeg 转 16k 单声道 WAV、解析输出、清理临时文件）
- `api/videos.rs`：transcript SSE（stage/meta/transcript/progress/done/error 事件名与旧版一致，前端零改动语义）
- 验收：夹具驱动的完整转写流程测试；本机工具在场时真实跑通

## 阶段 4：LLM 与 AI 能力

- `services/llm.rs`：OpenAI 兼容流式/非流式、Pollinations/Ollama、429/5xx 重试、免费通道串行锁 + 1.5s 最小间隔、长度上限
- `services/summarizer.rs`：模板/语言/风格规则与提示词逐字迁移
- `services/features.rs`：章节、翻译（断点续翻+批量回调落库）、润色、校对、高光、问答、文章
- SSE 事件与旧版对齐：delta/summary/chapters/result/translated/article/stage/progress/meta/done/error
- 验收：提示词快照测试 + 行为夹具测试

## 阶段 5：合集 / 下载 / 截图

- `api/collections.rs`：CRUD JSON + summarize/chat SSE（与旧事件流一致）
- `services/downloader.rs`：playurl DASH 选流、http 流式下载、ffmpeg 合并、进度事件去重
- `services/screenshots.rs`：ffmpeg -ss 抓帧、缓存复用、结果列表
- 验收：路由级测试

## 阶段 6：前端适配 + 全链路

- `static/app.js`：`/api/*` → `/api/v1/*`；其余事件名不变则最小改动
- 启动 Rust 服务，浏览器冒烟：解析→字幕→总结→章节→翻译→润色→校对→高光→问答→文章→下载→截图→合集
- 验收：页面功能与 Python 版一致

## 阶段 7：清理与最终验收

- 删除 `app.py`、`core/`、`requirements.txt`、`tests/`（Python 测试迁移为 Rust 测试后）、`__pycache__`、启动脚本改 Rust
- README 更新为 Rust 构建/运行说明
- 验收命令：`cargo fmt --check`、`cargo clippy -- -D warnings`、`cargo test`、`cargo run` + health + 页面冒烟
- `git status` 中不再存在 Python 运行文件

## API 决策（对设计规范的修订）

设计规范提出全新 `/api/v1` 事件协议（taskId、统一 chunk/result）。实施时调整为：
路由挂 `/api/v1` 前缀，但 SSE 事件名与 payload 保持与旧版逐字一致
（stage/meta/delta/summary/chapters/result/translated/article/progress/done/error）。
理由：前端事件处理逻辑无需重写，行为对照测试可直接比对事件流，降低迁移风险，
且满足“不减少前端功能”的硬约束。
