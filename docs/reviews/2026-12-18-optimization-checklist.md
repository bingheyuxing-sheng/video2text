# 代码优化清单（评审稿）

- 评审日期：2026-12-18
- 评审范围：`/home/bhyx/blbl/video2text` 当前工作区（Rust 后端 `src/` + 原生前端 `static/` + SQLite 仓储 + 测试）
- 关注维度：代码质量、架构设计、性能、可维护性、安全性、测试覆盖
- 评审方式：静态阅读全量源码；本地执行 `cargo test --offline` 验证测试状态
- 优先级定义：
  - **P0**：功能正确性或公网部署安全基线，建议发版/暴露前修复
  - **P1**：明显的性能、可靠性或测试缺口，建议近期迭代处理
  - **P2**：架构解耦、可维护性与一致性问题，可排期逐步整理

## 一、总览

| 编号 | 优先级 | 维度 | 问题摘要 | 位置 |
| --- | --- | --- | --- | --- |
| 1 | P0 | 正确性/安全 | 管理口令 Cookie 解析遇到任意无 `=` 的片段即提前返回 | `src/api/auth.rs:178-190` |
| 2 | P0 | 正确性/可靠性 | LLM 流式请求静默吞错，429/5xx 实际不重试 | `src/services/llm.rs:226-233, 299-303` |
| 3 | P0 | 安全/可用性 | 高成本接口无每客户端限流，信号量排队无超时 | `src/api/mod.rs:29-69`、`src/services/mod.rs:69-86` |
| 4 | P0 | 安全 | 错误响应泄露内部细节，缺少安全响应头 | `src/error.rs:77-80`、`src/api/health.rs:17-20`、`src/api/auth.rs:196` |
| 5 | P0 | 安全 | 出站地址校验存在 DNS Rebinding TOCTOU | `src/netguard.rs:96-140, 41-63` |
| 6 | P1 | 性能 | 翻译批处理 O(n²) 克隆与整表重写 | `src/services/features.rs:528-543`、`src/api/ai.rs:509-514` |
| 7 | P1 | 可靠性 | 清理缓存/文件与在途任务竞态，串行锁等待过长 | `src/api/videos.rs:244-278, 289-318` |
| 8 | P1 | 安全/可靠性 | 登录限流表只增不减，反代场景全部命中代理 IP | `src/api/auth.rs:133-153, 199-236` |
| 9 | P1 | 安全 | 下载文件、截图与缓存无租户隔离 | `src/api/mod.rs:70`、`src/repositories/content.rs:17-52` |
| 10 | P1 | 测试 | 缺 HTTP/SSE/核心流程测试；实测 8 个用例失败；兼容用例静默跳过 | `tests/`、`src/services/disk_governor.rs:482-654` |
| 11 | P2 | 可维护性 | SSE 样板代码在 5 处重复 | `src/api/{videos,ai,batch,media,collections}.rs`、`src/sse.rs` |
| 12 | P2 | 架构 | AI handler 与 `features.rs` 职责过粗、逻辑重复 | `src/api/ai.rs`、`src/services/features.rs` |
| 13 | P2 | 架构/可测试性 | 全局 `settings()` 与进程级信号量阻碍注入与测试 | `src/config.rs:169-172`、`src/services/mod.rs:24-63` |
| 14 | P2 | 可维护性 | 硬编码本机路径、`sh -c` 查找可执行文件、魔法超时 | `src/services/asr.rs:179-182`、`src/integrations/douyin_cdp.rs:129-132` |
| 15 | P2 | 可维护性/性能 | 迁移无版本、缓存无淘汰、全量解析 JSON、缺索引、未包事务 | `src/repositories/*` |
| 16 | P2 | 代码质量 | 死代码、依赖过重、路由重复注册、取整写法、SSE 头、前端单文件 | 见正文 |

## 二、P0 明细

### 1. 管理口令 Cookie 解析提前返回
- **位置**：`src/api/auth.rs:178-190`
- **问题**：`cookie_token` 遍历 `Cookie` 片段时使用了 `let (name, value) = part.trim().split_once('=')?;`，只要任意片段不含 `=`（或位于 `v2t_session` 之前的片段异常），整个函数即返回 `None`。
- **影响**：浏览器中存在其他格式稍异的 Cookie 时，`v2t_session` 被误判为未登录，`/manage`、`/api/v1/admin/catalog` 随机 401。
- **改进建议**：
  - 改为 `let Some((name, value)) = part.trim().split_once('=') else { continue };`。
  - 补充单测：`a=1; malformed; v2t_session=xxx` 应能正确解析。
- **验收标准**：新增单测通过；手动在含多个 Cookie 的浏览器下访问 `/manage` 稳定通过。

### 2. LLM 流式请求静默吞错且不重试
- **位置**：`src/services/llm.rs:226-233, 299-303`
- **问题**：
  - 429/500/502/503/504 命中分支后直接 `break 'attempts`，`max_retries` 未生效；
  - 重试耗尽后仅当 `last_error.starts_with("模型接口 HTTP")` 才 `yield Err`，超时、连接失败、“模型未返回内容”等错误被静默吞掉，流正常结束。
- **影响**：总结/翻译/问答失败时前端只看到空白结果或“没有生成内容”，且 429/5xx 无退避立即失败。
- **改进建议**：
  - 统一在所有失败路径 `yield Err(AppError::Llm(..))`；
  - 429/5xx 做指数退避重试（真正使用 `retry_wait`，删除 `let _ = retry_wait;`）；
  - 解析与重试逻辑抽成可测函数或配合本地 mock server 补测试。
- **验收标准**：mock 返回 500 两次后成功时请求成功；持续 500 时前端收到明确 error 事件；网络中断时不再出现“成功但空内容”。

### 3. 高成本接口缺少每客户端限流与队列超时
- **位置**：`src/api/mod.rs:29-69`、`src/services/mod.rs:69-86`、`src/services/downloader.rs:338-342`
- **问题**：
  - `transcript/analyze/translate/download/download-batch/transcripts/screenshots/chat` 均无需口令；
  - 保护手段只有全局信号量，且下载槽 `acquire_owned().await`、ASR 槽均无超时；
  - 磁盘回收默认每小时一次，下载上限默认 2 GiB。
- **影响**：单个客户端可占满下载/转写/模型名额，堆积挂起连接与 SSE 任务，在回收周期内写满磁盘；管理端一次 `forget` 200 条时，每条最多 6 把锁 × 2s 超时，请求本身可能被反代掐断。
- **改进建议**：
  - 增加基于 IP 的限流中间件（如 `tower-governor` 或自写令牌桶），限制请求速率和单 IP 并发 SSE 数；
  - 所有信号量 `acquire` 加统一超时，快速返回 429/503；
  - 下载前检查磁盘剩余配额，回收任务适当提高频率；
  - 批量接口限制单次批量或改异步任务 + 轮询。
- **验收标准**：压测下超额请求快速返回 429/503；磁盘达到配额时新下载被拒绝。

### 4. 错误响应泄露内部细节，缺少安全响应头
- **位置**：`src/error.rs:77-80`、`src/api/health.rs:17-20`、`src/api/auth.rs:196`
- **问题**：
  - `IntoResponse` 返回 `self.to_string()`，`Database`/`Internal` 会把 SQL 错误、文件路径、外部 URL 原样返回（SSE 路径用 `user_message()`，两条路径不一致）；
  - 设置 `APP_TOKEN` 后 `/api/v1/health` 仍公开模型名、`baseUrl`、本机工具存在性；
  - 无 CSP、`X-Content-Type-Options`、`Referrer-Policy`；session Cookie 缺 `Secure`。
- **影响**：信息泄露、便于探测部署环境；浏览器端 API Key 存于 `localStorage`，缺少 CSP 兜底。
- **改进建议**：
  - HTTP 层统一返回 `user_message()`，详细错误只记日志；
  - `health` 精简为存活/能力布尔值，或纳入管理口令保护；
  - 增加统一响应头中间件；HTTPS 部署时 Cookie 加 `Secure`。
- **验收标准**：构造数据库/IO 异常时响应不回显路径与 SQL；安全扫描无缺失头告警。

### 5. 出站地址校验存在 DNS Rebinding TOCTOU
- **位置**：`src/netguard.rs:96-140, 41-63`
- **问题**：`ensure_public_http_blocking` 在检查阶段解析一次 DNS，`reqwest` 建连时再解析一次，期间域名可被切换到内网 IP；重定向策略同样依赖二次解析校验。
- **影响**：公网部署时，用户提交的模型 `baseUrl`、字幕/媒体 URL 可绕过内网限制访问本机服务。
- **改进建议**：
  - 通过 `reqwest::ClientBuilder::dns_resolver` 注入自定义解析器：解析后校验 IP 并在连接建立时复用解析结果；
  - 至少对用户提交的 `baseUrl` 与重定向目标做解析结果锁定；
  - 补充 DNS 重绑定场景测试。
- **验收标准**：模拟解析结果在检查后变化时，请求被拒绝而非连向内网。

## 三、P1 明细

### 6. 字幕翻译批处理 O(n²)
- **位置**：`src/services/features.rs:528-543`、`src/api/ai.rs:509-514`
- **问题**：每批将累计全部 `out` 克隆后通过回调传出，回调里整段写入 `features` 表并把全量 `lines` 推给 SSE。
- **影响**：长视频（数百句）时 CPU、内存、网络流量与写放大随批次数平方增长。
- **改进建议**：`on_batch` 仅传本批新增行；SSE 只推增量；持久化按批 UPSERT 或只在结束时整体落库（保留已有断点语义）。
- **验收标准**：500 句字幕翻译时 SSE 单批负载仅含新增行，DB 写入次数与耗时线性增长。

### 7. 清理缓存/文件与在途任务的竞态
- **位置**：`src/api/videos.rs:244-278, 289-318`
- **问题**：`purge_cached_video` 依次用 2s 超时取 6 把锁，超时后忽略继续删除；`forget` 对最多 400 个 key 串行执行。在途转写/下载任务可能在删除后把内容或文件写回。
- **影响**：删除后缓存“复活”；管理页批量删除耗时可达数分钟。
- **改进建议**：并行或有界并发等待锁；超时返回“任务进行中”而非继续删；引入删除标记/版本号阻止回写；限制单次批量。
- **验收标准**：任务进行中执行删除时返回明确提示且不会被回写覆盖；200 条删除在合理时间内完成。

### 8. 登录限流表泄漏与反代误判
- **位置**：`src/api/auth.rs:133-153, 199-236`
- **问题**：`login_attempts` 仅在该 IP 再次访问时清理，随 IP 数无限增长；限流键取 `ConnectInfo` 的 peer IP，部署在反向代理后所有用户共享代理 IP，8 次失败即锁住管理员。
- **影响**：内存缓慢增长；限流失效或误伤管理员。
- **改进建议**：接入带 TTL 的缓存（或定期清理过期条目）；增加“信任反代”配置以读取 `X-Forwarded-For`；可按 token 与 IP 双维度限流。
- **验收标准**：长时间运行后限流表规模有界；反代配置下按真实客户端 IP 限流。

### 9. 下载文件、截图与缓存无租户隔离
- **位置**：`src/api/mod.rs:70`、`src/repositories/content.rs:17-52`
- **问题**：`/static` 直接暴露 `static/downloads`、`static/shots`，路径可由 BV 号/作品号推测；转写与总结缓存全局共享。
- **影响**：公网多用户部署时存在内容越权访问与带宽滥用风险（若定位为单机个人工具则可接受，但需要明确）。
- **改进建议**：下载/截图改为带鉴权或签名 token 的读取接口；或在 README 与启动日志中明确“单用户自托管”定位并给出公网加固建议。
- **验收标准**：评审确认产品定位；若保留现状，文档中已注明风险边界。

### 10. 测试覆盖不均与当前失败
- **位置**：`tests/behavior.rs`、`tests/store_repo.rs`、`src/services/disk_governor.rs:482-654`
- **实测**：`cargo test --offline` → **29 passed / 8 failed**，8 个失败全部位于 `disk_governor.rs:502` 的 `file.set_modified(modified).unwrap()`（疑似当前沙箱限制 `utimensat`；需在 CI/宿主环境复验）。测试助手直接 `unwrap`，未区分环境限制。
- **问题**：
  - 缺少 HTTP/路由级集成测试（鉴权 guard、合集 owner 隔离、SSE 事件流）；
  - 缺少 `llm.rs` 流解析/重试、`netguard` 重定向与解析校验、`extractor` 合并策略、`features` 递归拆分与 JSON 解析的测试；
  - `tests/store_repo.rs::legacy_db_readable` 在 `cache.db` 不存在时直接 `return`，CI 中等于静默跳过。
- **改进建议**：
  - 用 `tower::ServiceExt::oneshot` 搭路由测试（临时 DB + 固定 token）；
  - 将 `cache.db` 固定为仓库内小夹具；
  - `disk_governor` 测试对 `set_modified` 失败给出明确环境诊断或使用可注入时钟；
  - CI 增加 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`。
- **验收标准**：CI 全绿且无环境性静默跳过；鉴权与 SSE 关键路径有自动化测试。

## 四、P2 明细

### 11. SSE 样板代码重复
- **位置**：`src/api/{videos,ai,batch,media,collections}.rs`、`src/sse.rs`、`src/api/videos.rs:20-26`
- **问题**：`elapsed`、`sse_response`、`sse_headers` 在 5 个文件中各自复制；`videos::sse_headers` 与 `sse::headers` 重复定义。
- **建议**：统一收敛到 `sse.rs`（`sse::response(stream)`、`sse::elapsed_since(t0)`），删除各文件副本。
- **验收标准**：`grep "fn sse_response\|fn elapsed" src/api` 无重复定义。

### 12. AI 接口与 AI 服务职责过粗
- **位置**：`src/api/ai.rs`（660 行、8 个近同构 handler）、`src/services/features.rs`（1130 行）
- **问题**：每个 handler 重复“解析 body → canonical_url → 加锁 → 查缓存 → ensure_content → 生成 → 存 feature → SSE done/error”约 60 行；`translate_chunk`/`polish_batch` 的递归二分逻辑、`thematic_chapters`/`generate_highlights` 的时间缩放逻辑重复。
- **建议**：抽象 `run_feature_stream` 流水线；`features` 按能力拆分子模块，提取 `split_batches`、`scale_timestamps`、`complete_json` 公共函数。
- **验收标准**：`api/ai.rs` 各 handler 主体不超过约 20 行；重复逻辑只剩一处实现。

### 13. 全局单例阻碍测试与配置演进
- **位置**：`src/config.rs:169-172`、`src/services/mod.rs:24-63`、`src/state.rs:35`
- **问题**：`settings()` 与信号量均为进程级 `OnceLock`；服务层直接依赖 `Arc<AppState>` 与全局配置，测试无法注入配置，也难以支持多实例/热更新。`Settings::load` 手写 dotenv 不支持 `export` 与行内注释。
- **建议**：将 `Arc<Settings>` 与信号量收进 `AppState`；dotenv 解析换用成熟库或补齐语法。
- **验收标准**：单测可构造自定义配置的 `AppState`；`.env` 支持 `export KEY=VALUE` 与 `KEY=VALUE # 注释`。

### 14. 硬编码、子进程调用与魔法数
- **位置**：`src/services/asr.rs:179-182`、`src/integrations/douyin_cdp.rs:129-132`、`src/integrations/douyin_cdp.rs:440-467`
- **问题**：
  - `whisper_ld_library_path` 写死 `/home/bhyx/tools/cuda-root/...`，换机器即失效；
  - `find_chrome` 通过 `sh -c "command -v ..."` 查找，而 `util::tool_exists` 已有无子进程实现；
  - `capture_media` 中 6s 初始等待、24×1.5s 轮询、30s CDP 超时均为裸数字。
- **建议**：本机路径改由环境变量/项目相对路径探测；复用 `util::tool_exists`；超时提取为具名常量或配置项。
- **验收标准**：仓库内无写死的个人家目录路径；无 `sh -c` 调用。

### 15. 数据库层
- **位置**：`src/repositories/mod.rs`、`src/repositories/content.rs:97-144`、`src/repositories/collection.rs:333-367`
- **问题**：
  - 手写 `PRAGMA table_info` 迁移且无版本号；
  - `features`/`contents` 无 TTL 或容量淘汰，长期运行持续膨胀（当前 `cache.db` 约 2.2 MB）；
  - `list_briefs` 读取并解析最多 500 条完整 `content` JSON 只为取标题/作者；
  - `remove_urls_everywhere` 逐 URL 查询/删除；`collection_items(url)` 无索引；
  - `content::clear` 两条 DELETE 未包事务。
- **建议**：引入 `sqlx::migrate!` 版本化迁移；增加缓存清理策略；`list_briefs` 用 `json_extract` 或冗余列；批量 `IN (...)` 并补索引；`clear` 合并为单事务。
- **验收标准**：迁移可重复执行且带版本记录；`list_briefs` 不再反序列化全量内容；关键查询走索引。

### 16. 死代码与零碎质量问题
- **死代码**：`bilibili::best_audio_url`（`bilibili.rs:437`）、`ytdlp::bili_cookie_file`/`write_text`（`ytdlp.rs:369-382`）、`opts::timestamp`/`nfkc`（`opts.rs:257-264`），删除或接入。
- **依赖**：`Cargo.toml` 中 `tokio` 使用 `features=["full"]` 过重，`tower-http` 的 `cors` 特性未使用，`axum 0.7`/`rand 0.8` 偏旧，按需收紧/升级。
- **路由**：`src/api/mod.rs:60-64` 同一路径注册两次，合并为 `.route(path, post(..).delete(..))`。
- **数值取整**：`elapsed()` 以 `format!("{:.1}").parse().unwrap_or_default()` 实现，改为 `(secs * 10.0).round() / 10.0`。
- **SSE 头**：`src/sse.rs:45` 写入 `Connection: keep-alive`，HTTP/2 下为禁用头，建议移除。
- **前端**：`static/app.js` 3037 行单文件，渲染已统一走 `h()`/`textContent`（XSS 面控制良好，仅 `icon()` 使用常量 `innerHTML`），建议按功能拆分为 ES Module。

## 五、建议排期

| 阶段 | 内容 | 目标 |
| --- | --- | --- |
| 第 1 步 | #1、#2 | 修复明确的功能缺陷，补齐对应单测 |
| 第 2 步 | #3、#4、#5 | 公网暴露前的安全基线（限流、错误脱敏、响应头、出站校验） |
| 第 3 步 | #6、#7、#10 | 性能与回归保护（翻译写放大、删除竞态、测试补齐与 CI 门禁） |
| 第 4 步 | #8、#9 | 多用户/反代场景前的鉴权与隔离加固，并确认产品定位 |
| 持续 | #11–#16 | 每个迭代顺带完成 1–2 项架构清理 |

## 六、评审结论栏（待填写）

- 产品定位确认（单机自托管 / 公网多用户）：__________
- 本期纳入项：__________
- 责任人与时间点：__________
- 遗留风险接受项：__________

---

## 七、优化落地记录（2026-12-18）

以下 16 项已按清单完成落地（含配套单测/集成测试）。

| 编号 | 状态 | 落地内容 | 主要文件 |
| --- | --- | --- | --- |
| 1 | 已完成 | 修复 Cookie 解析遇到无 `=` 片段提前返回；补充畸形 Cookie、转发头、Secure 标记测试 | `src/api/auth.rs` |
| 2 | 已完成 | 429/5xx 指数退避重试；所有失败路径（HTTP/超时/网络/空完成）均向客户端推送错误事件；新增 SSE 行解析与重试单测 | `src/services/llm.rs`、`tests/llm_stream.rs` |
| 3 | 已完成 | 新增高成本接口按客户端每分钟限流（默认 60，可配置，返回 `429`+`Retry-After`）；下载/ASR/模型信号量等待统一带超时；下载目录达到上限时拒绝新下载 | `src/api/ratelimit.rs`、`src/services/mod.rs`、`src/services/downloader.rs`、`src/services/disk_governor.rs` |
| 4 | 已完成 | 错误响应统一走 `user_message()` 并记录完整日志、加 `no-store`；`health` 移除 `baseUrl`；新增 CSP / `X-Content-Type-Options` / `Referrer-Policy` / `X-Frame-Options`；反向代理 HTTPS 下会话 Cookie 加 `Secure` | `src/error.rs`、`src/api/health.rs`、`src/api/mod.rs`、`src/api/auth.rs` |
| 5 | 已完成 | 共享 HTTP 客户端注入 `SafeResolver`：解析结果只要含本机/内网地址即拒绝连接（服务端配置的模型主机白名单除外）；字幕下载与短链客户端同样加固 | `src/netguard.rs`、`src/state.rs`、`src/integrations/ytdlp.rs` |
| 6 | 已完成 | 翻译批处理只回传本批新增行并携带起始偏移；SSE 仅推送增量；前端按偏移回填；持久化改为已保存行增量合并，消除每批全量克隆与重复传输 | `src/services/features/translate.rs`、`src/api/ai.rs`、`static/app.js` |
| 7 | 已完成 | 清理缓存/文件并行取锁、整体 2s 超时；超时返回 `skipped` 而不删除；“删除”接口改为有界并发处理并上报跳过项 | `src/api/videos.rs`、`src/api/collections.rs` |
| 8 | 已完成 | 登录限流表在每次读写时清理过期条目；支持 `TRUST_PROXY=1` 从 `X-Forwarded-For` / `X-Real-IP` 识别真实客户端 IP | `src/api/auth.rs`、`src/config.rs` |
| 9 | 已完成 | 启动日志与 README 明确“单用户自托管”定位、公共下载目录与共享缓存的风险边界及公网部署建议（加访问控制 + `TRUST_PROXY=1`） | `src/main.rs`、`README.md` |
| 10 | 已完成 | 修复 `disk_governor` 测试依赖真实 `set_modified`（改为注入 mtime 覆盖，当前环境 8 个失败已全部通过）；旧库兼容测试自建夹具不再依赖本地 `cache.db`；新增路由级集成测试（鉴权/Cookie/限流/安全头/空间隔离/SSE）与 LLM mock 测试 | `src/services/disk_governor.rs`、`tests/store_repo.rs`、`tests/router.rs`、`tests/llm_stream.rs` |
| 11 | 已完成 | SSE 响应包装、耗时计算、响应头统一收敛到 `sse.rs`，删除 5 处重复 helper；移除 HTTP/2 禁用的 `Connection` 头 | `src/sse.rs`、`src/api/{videos,ai,batch,media,collections}.rs` |
| 12 | 已完成 | `api/ai.rs` 抽出 `FeatureSpec` + `cached_feature_response` 公共流水线（章节/润色/校对/高光复用）；`features.rs`（1130 行）拆分为 `features/{mod,chapters,translate,polish,highlights,proofread,chat}.rs`，去重时间缩放/数值解析逻辑 | `src/api/ai.rs`、`src/services/features/` |
| 13 | 已完成 | 移除全局 `settings()` 单例：`Settings` 与四个信号量收进 `AppState`（`Slots`），服务层显式接收 `&AppState`/`&Settings`，测试可注入配置；dotenv 支持 `export` 与行内注释 | `src/config.rs`、`src/state.rs`、`src/services/`、`src/integrations/` |
| 14 | 已完成 | 移除写死的 `/home/bhyx/tools/...` 路径，改为 `CUDA_HOME`/`CUDA_PATH`/`WHISPER_LD_LIBRARY_PATH` 与系统路径探测；`find_chrome` 改用 `util::find_in_path` 不再起 `sh -c`；CDP 等待/轮询/超时提取为具名常量 | `src/services/asr.rs`、`src/integrations/douyin_cdp.rs`、`src/util.rs` |
| 15 | 已完成 | 引入基于 `app_meta.schema_version` 的版本化迁移（v1 建表/补 owner，v2 补索引，幂等）；新增 `CACHE_TTL_DAYS` 缓存过期清理（启动+周期）；`list_briefs` 改用 `json_extract`；`remove_urls_everywhere` 批量 `IN`；补 `collection_items(url)` / `updated_at` 索引；`content::clear` 事务化 | `src/repositories/`、`src/services/disk_governor.rs`、`src/main.rs` |
| 16 | 已完成 | 删除死代码（`best_audio_url`、`bili_cookie_file`、`write_text`、`opts::timestamp`/`nfkc`）；收紧 tokio/tower-http 特性；合并重复路由声明；`elapsed()` 改为数值四舍五入；前端抽出 `static/js/core.js` 公共工具模块（`app.js`/`manage.js` 改为 ES Module） | `Cargo.toml`、`src/api/mod.rs`、`src/sse.rs`、`static/js/core.js`、`static/app.js`、`static/manage.js` |

### 验证结果

- `cargo fmt --check`：通过
- `cargo clippy --offline --all-targets -- -D warnings`：通过（0 warning）
- `cargo test --offline`：**75 passed / 0 failed**
  - lib 单测 51、`behavior` 10、`llm_stream` 3、`router` 5、`store_repo` 6
- 前端语法检查：`node --check` 通过（`static/js/core.js`、`static/app.js`、`static/manage.js`）

### 新增/变更配置项

- `CACHE_TTL_DAYS`（默认 30，`0` 关闭）：过期缓存清理天数
- `RATE_LIMIT_PER_MINUTE`（默认 60，`0` 关闭）：高成本接口每客户端每分钟上限
- `TRUST_PROXY`（默认 0）：反向代理后信任转发头识别真实 IP，并启用 Cookie `Secure`
- `WHISPER_LD_LIBRARY_PATH`（可选）：本地 whisper-cli 额外动态库目录

### 后续可选事项（不在本期清单内）

- 升级 `axum 0.7` / `rand 0.8` 等依赖到更新的主版本（需要联网更新依赖并回归）
- 如产品定位变化为多用户公网服务，可进一步把 `static/downloads`、`static/shots` 改为带鉴权/签名的读取接口，并为不同用户隔离转写缓存
