use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

use crate::models::{AppSettings, FileHit, SearchIssue, SearchSnapshot};
use crate::orchestrator::intent::ToolCall;
use crate::orchestrator::policy::{authorize, Decision};
use crate::orchestrator::result::ToolResult;
use crate::orchestrator::tool_registry;
use crate::services::{everything, music, netpath};
use crate::state::AppState;

const SEARCH_BUDGET: Duration = Duration::from_secs(8);
const SEARCH_PROGRESS_CAPACITY: usize = 128;

enum SearchProgress {
    Listing { es: PathBuf, paths: Vec<PathBuf> },
    Candidate { index: usize, result: Result<FileHit, SearchIssue> },
    Failed {
        error: everything::SearchError,
        es: Option<PathBuf>,
    },
    Finished,
}

struct CollectedSearch {
    es_path: Option<PathBuf>,
    paths: Option<Vec<PathBuf>>,
    candidates: Vec<Option<Result<FileHit, SearchIssue>>>,
    terminal_error: Option<everything::SearchError>,
    disconnected: bool,
    deadline_elapsed: bool,
}

async fn collect_search_progress(
    progress_rx: mpsc::Receiver<SearchProgress>,
    deadline: Instant,
) -> CollectedSearch {
    let mut collected = CollectedSearch {
        es_path: None,
        paths: None,
        candidates: Vec::new(),
        terminal_error: None,
        disconnected: false,
        deadline_elapsed: false,
    };
    let mut finished = false;
    loop {
        if Instant::now() >= deadline {
            collected.deadline_elapsed = true;
            break;
        }
        loop {
            match progress_rx.try_recv() {
                Ok(SearchProgress::Listing { es, paths }) => {
                    collected.es_path = Some(es);
                    collected.candidates = (0..paths.len()).map(|_| None).collect();
                    collected.paths = Some(paths);
                }
                Ok(SearchProgress::Candidate { index, result }) => {
                    if let Some(slot) = collected.candidates.get_mut(index) {
                        *slot = Some(result);
                    }
                }
                Ok(SearchProgress::Failed { error, es }) => {
                    collected.es_path = es;
                    collected.terminal_error = Some(error);
                    finished = true;
                }
                Ok(SearchProgress::Finished) => finished = true,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    collected.disconnected = true;
                    break;
                }
            }
        }
        if finished || collected.disconnected {
            break;
        }
        tokio::time::sleep(
            Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())),
        )
        .await;
    }
    collected
}

fn assemble_candidates(
    paths: &[PathBuf],
    candidates: &mut [Option<Result<FileHit, SearchIssue>>],
    deadline_elapsed: bool,
    disconnected: bool,
) -> (Vec<FileHit>, Vec<SearchIssue>) {
    let (pending_code, pending_reason) = if deadline_elapsed {
        (
            "deadline_exceeded",
            "搜索总预算已到期，未读取该路径的本地元数据",
        )
    } else if disconnected {
        (
            "worker_disconnected",
            "搜索 I/O worker 在候选元数据完成前退出",
        )
    } else {
        (
            "worker_incomplete",
            "搜索 I/O worker 未返回该候选的元数据结果",
        )
    };
    let mut hits = Vec::new();
    let mut issues = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        match candidates.get_mut(index).and_then(Option::take) {
            Some(Ok(hit)) => hits.push(hit),
            Some(Err(issue)) => issues.push(issue),
            None => issues.push(SearchIssue {
                path: path.to_string_lossy().to_string(),
                code: pending_code.into(),
                reason: pending_reason.into(),
            }),
        }
    }
    (hits, issues)
}

/// 唯一执行入口：先过策略，再按工具分发。
/// 前端永远不直接调用这里的子函数，只能通过 `send_command` 进来。
pub async fn execute(app: &AppHandle, call: &ToolCall) -> ToolResult {
    let started = Instant::now();

    let args = if call.arguments.is_null() {
        json!({})
    } else {
        call.arguments.clone()
    };

    // 模型主动要求确认时不执行：宁可不做，也不替用户按下确认
    if call.requires_confirmation {
        return ToolResult::denied(
            &call.tool,
            "模型认为该操作需要确认，确认流程尚未实现，本次没有执行",
        )
        .with_elapsed(started.elapsed().as_millis() as u64);
    }

    // 搜索单列：它除了 ToolResult 还要产出「本次请求的快照」，
    // 并且被策略拒绝时也必须发布本次的错误快照，避免界面停留在上一次成功结果。
    // 策略校验在 run_search 内部完成，规则与下面其它工具一致。
    if call.tool == "file.search" {
        let mut result = run_search(app, &args).await.result;
        result.elapsed_ms = Some(started.elapsed().as_millis() as u64);
        return result;
    }

    match authorize(&call.tool, &args) {
        Decision::Deny(reason) => {
            return ToolResult::denied(&call.tool, format!("已拒绝执行：{reason}"))
                .with_elapsed(started.elapsed().as_millis() as u64)
        }
        Decision::RequireConfirm => {
            // M1 未实现确认弹窗；宁可拒绝也不静默执行
            return ToolResult::denied(
                &call.tool,
                "该操作需要用户确认，确认弹窗尚未实现，本次没有执行",
            )
            .with_elapsed(started.elapsed().as_millis() as u64);
        }
        Decision::Allow => {}
    }

    let mut result = match call.tool.as_str() {
        // 这四个固定操作直接走 WinRT 媒体会话，并做状态回读
        "music.pause" | "music.resume" | "music.next" | "music.previous" => {
            // 播放控制不是幂等操作：两个回合同时按「下一首」会跳两首。
            // 锁只覆盖控制+回读，不覆盖模型推理。
            let state = app.state::<AppState>();
            let _guard = state.music_lock.lock().await;
            music::control(call.tool.trim_start_matches("music.")).await
        }
        "music.play_track" => {
            let state = app.state::<AppState>();
            let _guard = state.music_lock.lock().await;
            music::play_track(&args).await
        }
        "music.play_liked" => music::liked_order_unavailable(),
        "file.reveal" => reveal_file(app, &args),
        "app.launch" => launch_app_smart(app, &args).await,
        "system.volume" => crate::services::volume::set(args["value"].as_u64().unwrap_or(101)).await,
        "weather.get" => {
            let s = app.state::<AppState>().settings.settings();
            crate::services::weather::get(s.weather_enabled, &s.city, args["day"].as_u64().unwrap_or(0)).await
        }
        other => ToolResult::failed(other, "工具未实现"),
    };

    result.elapsed_ms = Some(started.elapsed().as_millis() as u64);
    result
}

fn settings_of(app: &AppHandle) -> AppSettings {
    app.state::<AppState>().settings.settings()
}

/// 一次搜索请求的完整结果。
///
/// `snapshot` 是**本次请求**的快照，命令入口直接把它返回给发起方，
/// 不再「执行完再去读全局 last_search」猜归属（Q02）。
/// `accepted` 为 false 表示这次搜索结果已被更新的搜索取代，
/// 它仍然如实返回，但不会改变任何共享状态。
pub struct SearchOutcome {
    pub result: ToolResult,
    pub snapshot: SearchSnapshot,
    pub accepted: bool,
}

/// 文件面板 / 独立搜索窗的入口：自带策略校验，返回本次请求的快照。
pub async fn run_search(app: &AppHandle, args: &serde_json::Value) -> SearchOutcome {
    let mut outcome = match authorize("file.search", args) {
        Decision::Allow => search_files(app, args).await,
        Decision::Deny(reason) => reject_search(app, args, format!("已拒绝执行：{reason}")),
        Decision::RequireConfirm => reject_search(
            app,
            args,
            "该操作需要用户确认，确认弹窗尚未实现，本次没有执行".to_string(),
        ),
    };
    if !outcome.accepted {
        // 命令直返也会到达前端；显式标 stale，避免未广播的旧请求绕过 latest-wins。
        outcome.snapshot.stale = true;
        if let Some(data) = outcome.result.data.as_mut() {
            data["snapshot"]["stale"] = json!(true);
        }
        log::info!(
            "搜索 revision={} 未被接纳（已有更新的搜索已开始）",
            outcome.snapshot.revision
        );
    }
    outcome
}

/// 搜索被策略拒绝时也要产出**本次**的快照：空结果 + 原因 + 新 revision。
/// 旧实现会在这里返回上一次成功的数据，等于用旧结果掩盖本次失败。
fn reject_search(app: &AppHandle, args: &serde_json::Value, message: String) -> SearchOutcome {
    let state = app.state::<AppState>();
    let revision = state.next_search_revision();
    let query = args
        .get("query")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let snapshot = SearchSnapshot {
        request_id: Uuid::new_v4().to_string(),
        revision,
        query,
        hits: Vec::new(),
        at: now_ms(),
        demo: false,
        partial: false,
        issues: Vec::new(),
        error: Some(message.clone()),
        stale: false,
    };
    let accepted = apply_search(app, snapshot.clone());
    SearchOutcome {
        result: ToolResult::denied("file.search", message).with_data(search_data(&snapshot)),
        snapshot,
        accepted,
    }
}

/// 工具结果的 data 带类型标识与整份快照：
/// 前端据此走 `files.applySnapshot`，而不是把裸数组 `setResults` 进界面（绕过 revision）。
fn search_data(snapshot: &SearchSnapshot) -> serde_json::Value {
    json!({ "kind": "file_search", "snapshot": snapshot })
}

async fn search_files(app: &AppHandle, args: &serde_json::Value) -> SearchOutcome {
    let deadline = Instant::now() + SEARCH_BUDGET;
    let query = args
        .get("query")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    // 序号在**搜索开始**时分配：后发起但先返回的搜索序号更大，
    // 结果窗口据此丢弃慢返回的旧请求，不会出现「新结果被旧结果覆盖」。
    let revision = app.state::<AppState>().next_search_revision();
    let request_id = Uuid::new_v4().to_string();

    // 所有失败分支共用：发一份本次的空快照（含 error），并返回对应的 ToolResult
    let fail = |status_failed: bool, msg: String, evidence: Vec<String>| -> SearchOutcome {
        let snapshot = SearchSnapshot {
            request_id: request_id.clone(),
            revision,
            query: query.clone(),
            hits: Vec::new(),
            at: now_ms(),
            demo: false,
            partial: false,
            issues: Vec::new(),
            error: Some(msg.clone()),
            stale: false,
        };
        let accepted = apply_search(app, snapshot.clone());
        let result = if status_failed {
            ToolResult::failed("file.search", msg)
        } else {
            ToolResult::unverified("file.search", msg)
        }
        .with_evidence(evidence)
        .with_data(search_data(&snapshot));
        SearchOutcome {
            result,
            snapshot,
            accepted,
        }
    };

    let settings = settings_of(app);
    let limit = args
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or(settings.everything.default_limit as usize)
        .clamp(1, 100);

    // 扩展名与修改时间：要么真正生效，要么明确拒绝，不能声明了却静默忽略。
    // 关键：es.exe 每个 argv 是一个搜索词，整串必须拆成多个参数；选项隔离在 build_args 做（Q01）。
    let mut terms = everything::split_terms(&query);
    if terms.is_empty() {
        return fail(
            true,
            "搜索关键词不能为空".to_string(),
            vec!["query: <empty>".into()],
        );
    }

    if let Some(raw) = args.get("extension").and_then(serde_json::Value::as_str) {
        let Some(ext) = sanitize_extension(raw) else {
            return fail(
                true,
                format!("扩展名不合法：{raw}"),
                vec![format!("extension: {raw}")],
            );
        };
        terms.push(format!("ext:{ext}"));
    }

    if !args.get("modified_after").is_none_or(serde_json::Value::is_null) {
        let Some(date) = args
            .get("modified_after")
            .and_then(serde_json::Value::as_str)
            .and_then(sanitize_date)
        else {
            return fail(
                true,
                "modified_after 需要 YYYY-MM-DD 格式（本地时区）".to_string(),
                vec!["modified_after: invalid".into()],
            );
        };
        terms.push(format!("dm:>={date}"));
    }

    // 只用于日志与证据展示，实际执行用的是 terms。
    let es_query = terms.join(" ");

    let (progress_tx, progress_rx) = mpsc::sync_channel(SEARCH_PROGRESS_CAPACITY);
    let configured_es = settings.everything.es_path.clone();
    let worker_terms = terms.clone();
    // tracked 回执用于区分「在队列里等到超时」与「真的开工后跑慢了」
    let submitted = everything::submit_blocking_tracked(move || {
        let es = match everything::resolve_es_until(&configured_es, deadline) {
            Ok(Some(path)) => path,
            Ok(None) => {
                let _ = progress_tx.try_send(SearchProgress::Failed {
                    error: everything::SearchError::Unavailable,
                    es: None,
                });
                return;
            }
            Err(error) => {
                let _ = progress_tx.try_send(SearchProgress::Failed { error, es: None });
                return;
            }
        };
        // 文件在前（新的在前）、文件夹补位：直接按名称排序时前 20 条常常全是文件夹
        let paths = match everything::search_ranked(&es, &worker_terms, limit, deadline) {
            Ok(paths) => paths,
            Err(error) => {
                let _ = progress_tx.try_send(SearchProgress::Failed {
                    error,
                    es: Some(es),
                });
                return;
            }
        };
        if Instant::now() >= deadline {
            let _ = progress_tx.try_send(SearchProgress::Failed {
                error: everything::SearchError::Timeout,
                es: Some(es),
            });
            return;
        }
        if progress_tx
            .try_send(SearchProgress::Listing {
                es: es.clone(),
                paths: paths.clone(),
            })
            .is_err()
        {
            return;
        }

        // 每个候选完成时回传一次进度。本地候选先核验、网络候选（UNC/映射盘）排最后（D31），
        // 网络 stat 在专用线程里、最多等 2 s，失联主机熔断 60 s（D32/D33，见 services::netpath）。
        // 本地 metadata 若仍卡住，调用方到 deadline 照样返回已完成候选 + 未验证路径。
        let locations: Vec<netpath::Location> = paths.iter().map(|p| netpath::locate(p)).collect();
        for index in netpath::local_first_order(&locations) {
            let path = &paths[index];
            let result = if Instant::now() >= deadline {
                Err(SearchIssue {
                    path: path.to_string_lossy().to_string(),
                    code: "deadline_exceeded".into(),
                    reason: "搜索总预算已到期，未读取该路径的本地元数据".into(),
                })
            } else {
                match file_hit_at(path, &locations[index], deadline) {
                    Ok(hit) if Instant::now() < deadline => Ok(hit),
                    Ok(_) => Err(SearchIssue {
                        path: path.to_string_lossy().to_string(),
                        code: "deadline_exceeded".into(),
                        reason: "读取该路径元数据时搜索总预算已到期，结果未纳入可信索引".into(),
                    }),
                    Err((code, reason)) => Err(SearchIssue {
                        path: path.to_string_lossy().to_string(),
                        code: code.into(),
                        reason,
                    }),
                }
            };
            if progress_tx
                .try_send(SearchProgress::Candidate { index, result })
                .is_err()
            {
                return;
            }
        }
        let _ = progress_tx.try_send(SearchProgress::Finished);
    });
    let ticket = match submitted {
        Ok(ticket) => ticket,
        Err(error) => {
            let unavailable = matches!(error, everything::SearchError::WorkerBusy | everything::SearchError::WorkerUnavailable);
            return fail(
                !unavailable,
                error.to_string(),
                vec![format!("query: {es_query}"), format!("revision: {revision}")],
            );
        }
    };

    let mut collected = collect_search_progress(progress_rx, deadline).await;

    if let Some(error) = collected.terminal_error.take() {
        let message = search_error_message(error);
        return fail(
            true,
            message,
            vec![
                format!("es.exe: {}", collected.es_path.as_ref().map(|path| path.display().to_string()).unwrap_or_else(|| "unresolved".into())),
                format!("query: {es_query}"),
                format!("revision: {revision}"),
            ],
        );
    }
    let Some(paths) = collected.paths.take() else {
        // 三件事分开报：worker 没了 / 一直没轮到 / 开工了自己跑慢。
        // 「一直没轮到」通常是两个 worker 卡在离线盘或网络盘上，用户能做的是断开那块盘，
        // 而不是无尽重试——所以不能与普通超时共用一句话。
        let error = if collected.disconnected {
            everything::SearchError::WorkerUnavailable
        } else if !ticket.started() {
            everything::SearchError::WorkerQueuedTimeout
        } else if collected.deadline_elapsed {
            everything::SearchError::Timeout
        } else {
            everything::SearchError::Process("搜索 worker 未返回候选".into())
        };
        return fail(
            true,
            error.to_string(),
            vec![format!("query: {es_query}"), format!("revision: {revision}")],
        );
    };

    let (hits, issues) = assemble_candidates(
        &paths,
        &mut collected.candidates,
        collected.deadline_elapsed,
        collected.disconnected,
    );

    let es_display = collected
        .es_path
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "unresolved".into());
    let partial = !issues.is_empty();
    let message = if partial {
        format!(
            "部分结果：{} 个候选已验证，{} 个路径元数据未验证；可展开查看原因",
            hits.len(),
            issues.len()
        )
    } else if hits.is_empty() {
        format!("没有找到包含「{query}」的文件，可以换个关键词或放宽条件")
    } else {
        format!("Everything 返回 {} 个已验证候选", hits.len())
    };
    let evidence = vec![
        format!("es.exe: {es_display}"),
        format!("query: {es_query}"),
        format!("candidates: {}", paths.len()),
        format!("verified hits: {}", hits.len()),
        format!("candidate issues: {}", issues.len()),
        format!("deadline budget: {}ms", SEARCH_BUDGET.as_millis()),
        format!("revision: {revision}"),
    ];

    let snapshot = SearchSnapshot {
        request_id,
        revision,
        query,
        hits,
        at: now_ms(),
        demo: false,
        partial,
        issues,
        error: None,
        stale: false,
    };
    let accepted = apply_search(app, snapshot.clone());
    let result = if partial {
        ToolResult::unverified("file.search", message)
    } else {
        ToolResult::success("file.search", message)
    }
    .with_evidence(evidence)
    .with_data(search_data(&snapshot));
    SearchOutcome {
        result,
        snapshot,
        accepted,
    }
}

fn search_error_message(error: everything::SearchError) -> String {
    match error {
        everything::SearchError::IpcQueryFailed { code, detail } if code >= 0 => {
            everything::explain_exit(Some(code), &detail)
        }
        everything::SearchError::IpcQueryFailed { detail, .. } => {
            everything::explain_exit(None, &detail)
        }
        other => other.to_string(),
    }
}

/// 发布搜索快照：接纳与否、快照与可信索引的替换，全在 `SearchState` 的一把锁内完成。
fn apply_search(app: &AppHandle, snapshot: SearchSnapshot) -> bool {
    let applied = match app.state::<AppState>().search.lock() {
        Ok(mut guard) => guard.accept(snapshot.clone()),
        Err(_) => false,
    };

    if applied {
        let _ = app.emit("files/found", &snapshot);
    } else {
        log::info!(
            "丢弃过期搜索快照 revision={}（已有更新的搜索接管）",
            snapshot.revision
        );
    }
    applied
}

fn sanitize_extension(raw: &str) -> Option<String> {
    let ext = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if ext.is_empty() || ext.len() > 8 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        None
    } else {
        Some(ext)
    }
}

/// 只接受 YYYY-MM-DD，避免把任意字符串拼进 Everything 查询。
///
/// 旧实现只检查 1..=12 / 1..=31，于是 `2026-02-31` 会被当成合法日期送进
/// Everything——它不会报错，只会给出「看起来正常但没人能解释」的零命中。
fn sanitize_date(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() != 10 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let ok = s
        .chars()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    if !ok {
        return None;
    }
    let year: u32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if (1..=max_day).contains(&day) {
        Some(s.to_string())
    } else {
        None
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Windows 长路径（>260 字符）在未启用 LongPathsEnabled 的机器上，
/// 普通 metadata 调用会失败；用 \\?\ 扩展长度前缀重试。
/// 只做纯转换：短路径交给调用方决定是否值得多花一次系统调用。
fn to_extended_path(raw: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let s = raw.trim();
        if s.is_empty() || !Path::new(s).is_absolute() {
            return None;
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return Some(format!(r"\\?\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\") {
            // UNC 路径：\\server\share → \\?\UNC\server\share
            return Some(format!(r"\\?\UNC\{rest}"));
        }
        return Some(format!(r"\\?\{s}"));
    }
    #[cfg(not(windows))]
    {
        let _ = raw;
        None
    }
}

/// 读元数据；失败先别判死：可能是长路径，用扩展前缀重试一次。
/// 错误带 Win32 码，供网络闸门区分「主机失联」与「主机答话了但文件不在」。
fn read_metadata(path: &Path) -> Result<std::fs::Metadata, netpath::ReadError> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(meta),
        Err(first_error) => {
            let code = first_error.raw_os_error();
            let raw = path.to_string_lossy();
            if raw.len() <= 240 {
                return Err((code, format!("无法读取候选元数据：{first_error}")));
            }
            let Some(extended) = to_extended_path(&raw) else {
                return Err((code, format!("无法读取候选元数据：{first_error}")));
            };
            std::fs::metadata(extended).map_err(|retry_error| {
                (
                    retry_error.raw_os_error().or(code),
                    format!("普通路径失败：{first_error}；长路径重试失败：{retry_error}"),
                )
            })
        }
    }
}

#[cfg(test)]
fn file_hit(path: &Path) -> Result<FileHit, (&'static str, String)> {
    file_hit_at(path, &netpath::locate(path), Instant::now() + SEARCH_BUDGET)
}

fn file_hit_at(
    path: &Path,
    location: &netpath::Location,
    deadline: Instant,
) -> Result<FileHit, (&'static str, String)> {
    let meta = match location {
        netpath::Location::Local => {
            read_metadata(path).map_err(|(_, reason)| ("metadata_unavailable", reason))?
        }
        netpath::Location::Network(host) => {
            let owned = path.to_path_buf();
            netpath::metadata_with(host, deadline.saturating_duration_since(Instant::now()), move || {
                read_metadata(&owned)
            })
            .map_err(|issue| (issue.code, issue.reason))?
        }
    };
    let name = path
        .file_name()
        .ok_or(("metadata_unavailable", "无法从候选路径读取文件名".to_string()))?
        .to_string_lossy()
        .to_string();
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let modified_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);

    Ok(FileHit {
        id: Uuid::new_v4().to_string(),
        name,
        path: path.to_string_lossy().to_string(),
        extension,
        modified_at,
        size_bytes: if meta.is_file() { Some(meta.len()) } else { None },
        kind: if meta.is_dir() { "folder" } else { "file" }.into(),
        demo: false,
    })
}

fn lookup_hit(app: &AppHandle, id: &str) -> Option<FileHit> {
    app.state::<AppState>()
        .search
        .lock()
        .ok()
        .and_then(|state| state.lookup(id))
}

/// 打开/定位前的存在性检查。`open_file` 是同步命令、跑在主线程上：对失联 UNC 直接
/// `path.exists()` 会让整个应用冻结 50 s 以上（2026-11-11 实测），所以网络路径走 netpath 闸门。
fn existence_failure(tool: &str, path: &Path, shown: &str) -> Option<ToolResult> {
    match netpath::exists_guarded(path) {
        Ok(true) => None,
        Ok(false) => Some(ToolResult::failed(tool, format!("文件已不存在：{shown}"))),
        Err(issue) => Some(ToolResult::failed(tool, format!("暂时无法访问：{}", issue.reason))),
    }
}

fn reveal_file(app: &AppHandle, args: &serde_json::Value) -> ToolResult {
    let id = args.get("id").and_then(serde_json::Value::as_str).unwrap_or("");
    let Some(hit) = lookup_hit(app, id) else {
        return ToolResult::failed(
            "file.reveal",
            "这个结果已失效，请重新搜索后再定位（不允许使用模型自己编造的路径）",
        );
    };

    let path = PathBuf::from(&hit.path);
    if let Some(failed) = existence_failure("file.reveal", &path, &hit.path) {
        return failed;
    }

    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.arg(format!("/select,{}", hit.path));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    match cmd.spawn() {
        Ok(_) => ToolResult::success("file.reveal", format!("已在资源管理器中定位：{}", hit.name))
            .with_evidence(vec![format!("explorer /select,{}", hit.path)]),
        Err(e) => ToolResult::failed("file.reveal", format!("无法打开资源管理器：{e}")),
    }
}

/// 「打开」允许的文件类型：只交给我们确认过不会执行代码的格式。
/// 可执行文件、脚本、快捷方式、安装包一律拒绝——搜索结果是不可信输入，
/// 用户可能只是随手点了一个看起来像文档的 exe（Q09）。
const OPENABLE_EXT: &[&str] = &[
    "txt", "md", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "json", "log", "ini",
    "yaml", "yml", "html", "htm", "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "mp3", "wav",
    "flac", "m4a", "mp4", "mkv", "avi", "mov", "zip", "7z", "rar",
];

const DENIED_EXT: &[&str] = &[
    "exe", "bat", "cmd", "com", "scr", "pif", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf",
    "wsh", "msi", "msp", "lnk", "url", "reg", "hta", "jar", "cpl", "dll", "ocx",
];

/// 「能不能把这条搜索结果交给默认程序」的纯策略。
/// 目录不执行内容；文件必须命中白名单，且不能是可执行/脚本类型。
pub fn open_policy(kind: &str, ext: &str) -> Result<(), String> {
    let ext = ext.trim_start_matches('.').to_lowercase();
    if kind == "folder" {
        return Ok(());
    }
    if DENIED_EXT.contains(&ext.as_str()) {
        return Err(format!(
            "出于安全考虑不打开 .{ext} 文件（可执行/脚本/快捷方式）。可以在资源管理器中定位后自行决定"
        ));
    }
    if !OPENABLE_EXT.contains(&ext.as_str()) {
        return Err(format!(".{ext} 不在可打开的类型白名单内；可以先用「定位」查看"));
    }
    Ok(())
}

/// 文件打开的目录范围。产品决定（2026-11-07）：**全盘，含系统目录**。
///
/// 这是一个明确选择，不是"忘了加目录白名单"。理由与代价：
///
/// - 用户会把「在 C:\Windows 下找日志/驱动说明」当成正常需求，目录白名单会让这类搜索点了没反应；
/// - 目录白名单给的安全感是假的：改名的恶意文档照样在用户目录里，而系统目录里的 .log/.txt 完全无害；
/// - 真正的风险由**类型闸门**承担（可执行/脚本/快捷方式一律拒绝，见 `DENIED_EXT`），
///   而不是靠路径前缀猜意图。
///
/// 保留成函数而不是删掉判断，是为了让这个决定可审计：将来若要收紧到"仅用户目录"，
/// 只改这里，不必在调用点里找散落的判断。
pub const OPEN_SCOPE: &str = "whole-disk";

/// 目录范围判定：全盘放行，只拒绝无法定位到具体文件的路径（相对/空）。
///
/// 返回作用域名，供 evidence 记录"这次打开是哪条策略放行的"。
pub fn scope_allows(path: &Path) -> Result<&'static str, String> {
    if path.as_os_str().is_empty() {
        return Err("路径为空".into());
    }
    if !path.is_absolute() {
        return Err("只允许打开绝对路径".into());
    }
    Ok(OPEN_SCOPE)
}

/// 打开文件：只接受可信 ID，并按类型策略决定「能不能交给默认程序」。
///
/// 与 `file.reveal` 的区别：定位（explorer /select）不执行文件，任何类型都安全；
/// 打开会把文件交给关联程序，等于执行入口，必须白名单。
///
/// 目录范围见 `OPEN_SCOPE`：全盘（含系统目录）允许，拦住执行类文件的是类型闸门，不是路径。
pub fn open_file_by_id(app: &AppHandle, id: &str) -> ToolResult {
    let state = app.state::<AppState>();
    let (revision, hit) = match state.search.lock() {
        Ok(guard) => (guard.snapshot_revision(), guard.lookup(id)),
        Err(_) => (0, None),
    };

    let Some(hit) = hit else {
        return ToolResult::failed("file.reveal", "结果已失效，请重新搜索后再打开");
    };

    let path = PathBuf::from(&hit.path);
    let scope = match scope_allows(&path) {
        Ok(scope) => scope,
        Err(reason) => return ToolResult::failed("file.reveal", reason),
    };
    if let Some(failed) = existence_failure("file.reveal", &path, &hit.path) {
        return failed;
    }

    let ext = hit.extension.to_lowercase();
    if let Err(reason) = open_policy(&hit.kind, &ext) {
        return ToolResult::denied("file.reveal", reason)
            .with_evidence(vec![format!("open denied: ext={ext} scope={scope}")]);
    }

    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.arg(&hit.path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    match cmd.spawn() {
        Ok(_) => ToolResult::success("file.reveal", format!("已请求系统打开：{}", hit.name))
            .with_evidence(vec![
                format!("explorer.exe {}", hit.path),
                format!("search revision: {revision}"),
                format!("open scope: {scope}"),
            ]),
        Err(e) => ToolResult::failed("file.reveal", format!("打开失败：{e}")),
    }
}

/// 按名字打开：先字面匹配；没对上再请本地模型从「已安装软件名单」里挑一个。
/// 模型只能选名单里的原名，选不出来就如实说没找到——它不能凭空给出路径。
async fn launch_app_smart(app: &AppHandle, args: &serde_json::Value) -> ToolResult {
    let name = args.get("name").and_then(serde_json::Value::as_str).map(str::trim).unwrap_or("");
    if name.is_empty() {
        return launch_app(app, args);
    }
    if let Some(entry) = crate::services::apps::resolve(name) {
        return open_entry(&entry, None);
    }
    let entries = crate::services::apps::candidates();
    let _ = crate::state::ensure_builtin_llm_async(app, std::time::Duration::from_secs(20)).await;
    let lm = app.state::<AppState>().lm_settings();
    let probe = crate::services::lm_studio::probe(&lm.endpoint, &lm.model_id, 1500).await;
    if let Some(model) = probe.effective_model {
        let names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
        let budget = lm.timeout_ms.clamp(2000, 8000);
        if let Ok(Some(pick)) = crate::services::lm_studio::pick_app(&lm.endpoint, &model, name, &names, budget).await {
            if let Some(entry) = entries.iter().find(|e| e.name == pick) {
                return open_entry(entry, Some(name));
            }
        }
    }
    ToolResult::failed(
        "app.launch",
        format!("开始菜单里没找到「{name}」这个软件；如果它是文件，可以说「找一下{name}」"),
    )
}

fn open_entry(entry: &crate::services::apps::AppEntry, guessed_from: Option<&str>) -> ToolResult {
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.arg(&entry.path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let message = match guessed_from {
        Some(q) => format!("没有叫「{q}」的软件，按意思打开了「{}」", entry.name),
        None => format!("已打开「{}」", entry.name),
    };
    match cmd.spawn() {
        Ok(_) => ToolResult::success("app.launch", message).with_evidence(vec![entry.path.display().to_string()]),
        Err(e) => ToolResult::failed("app.launch", format!("打开「{}」失败：{e}", entry.name)),
    }
}

/// 同步入口（白名单 appId 或字面匹配），供不需要模型的路径使用
#[allow(dead_code)]
fn launch_named(name: &str) -> ToolResult {
    let Some(entry) = crate::services::apps::resolve(name) else {
        return ToolResult::failed(
            "app.launch",
            format!("开始菜单里没找到叫「{name}」的软件；如果它是文件，可以说「找一下{name}」"),
        );
    };
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.arg(&entry.path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.spawn() {
        Ok(_) => ToolResult::success("app.launch", format!("已打开「{}」", entry.name))
            .with_evidence(vec![entry.path.display().to_string()]),
        Err(e) => ToolResult::failed("app.launch", format!("打开「{}」失败：{e}", entry.name)),
    }
}

fn launch_app(_app: &AppHandle, args: &serde_json::Value) -> ToolResult {
    if let Some(name) = args.get("name").and_then(serde_json::Value::as_str).map(str::trim) {
        if !name.is_empty() {
            return launch_named(name);
        }
    }
    let app_id = args
        .get("appId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");

    if !tool_registry::ALLOWED_APPS.contains(&app_id) {
        return ToolResult::denied("app.launch", format!("应用不在白名单内：{app_id}"));
    }

    // 区分「可执行文件」与「交给资源管理器打开的路径/协议」：
    // explorer.exe notepad.exe 并不会启动记事本，只会去找同名文件。
    let (program, argument, display): (String, Option<String>, String) = match app_id {
        "downloads" => {
            let Some(home) = std::env::var("USERPROFILE").ok() else {
                return ToolResult::failed("app.launch", "读不到用户目录，无法定位下载文件夹");
            };
            let dir = format!("{home}\\Downloads");
            ("explorer.exe".into(), Some(dir.clone()), format!("explorer.exe {dir}"))
        }
        "explorer" => ("explorer.exe".into(), None, "explorer.exe".into()),
        "settings" => (
            "explorer.exe".into(),
            Some("ms-settings:".into()),
            "explorer.exe ms-settings:".into(),
        ),
        "notepad" => ("notepad.exe".into(), None, "notepad.exe".into()),
        "qqmusic" => match find_qqmusic() {
            Some(path) => (path.clone(), None, path),
            None => (
                "explorer.exe".into(),
                Some("qqmusic://".into()),
                "explorer.exe qqmusic://".into(),
            ),
        },
        other => {
            return ToolResult::denied("app.launch", format!("应用不在白名单内：{other}"));
        }
    };

    let mut cmd = std::process::Command::new(&program);
    if let Some(arg) = &argument {
        cmd.arg(arg);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    match cmd.spawn() {
        Ok(_) => ToolResult::success("app.launch", format!("已打开「{}」", app_display_name(app_id)))
            .with_evidence(vec![display]),
        Err(e) => ToolResult::failed("app.launch", format!("启动失败：{e}")),
    }
}

fn app_display_name(app_id: &str) -> &'static str {
    match app_id {
        "downloads" => "下载文件夹",
        "explorer" => "文件资源管理器",
        "settings" => "系统设置",
        "notepad" => "记事本",
        "qqmusic" => "QQ 音乐",
        _ => "应用",
    }
}

fn find_qqmusic() -> Option<String> {
    let candidates = [
        ("ProgramFiles", "Tencent\\QQMusic\\QQMusic.exe"),
        ("ProgramFiles(x86)", "Tencent\\QQMusic\\QQMusic.exe"),
    ];
    for (var, rel) in candidates {
        if let Ok(base) = std::env::var(var) {
            let p = PathBuf::from(base).join(rel);
            if p.is_file() {
                return Some(p.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// 健康缓存有效期：界面轮询远快于此，没必要每次拉起 es.exe
const HEALTH_TTL: Duration = Duration::from_secs(4);
const HEALTH_ES_BUDGET: Duration = Duration::from_secs(2);
/// 语音握手预算：只握手不加载模型，但 Python 冷启动要时间；超时如实标「未完成」
const HEALTH_SPEECH_BUDGET: Duration = Duration::from_secs(3);

/// 静态资源定位：安装后是 resource_dir/assets/…，开发期是仓库 public/assets/…。
/// 两者都试，但不拿 CWD 猜安装位置（CWD 在快捷方式启动时并不可靠）。
fn resource_exists(app: &AppHandle, rel: &str) -> bool {
    let rel = rel.trim_start_matches('/');
    if let Ok(dir) = app.path().resource_dir() {
        if dir.join("assets").join(rel).is_file() || dir.join(rel).is_file() {
            return true;
        }
    }
    let dev = Path::new("public").join("assets").join(rel);
    let dev_parent = Path::new("../public").join("assets").join(rel);
    dev.is_file() || dev_parent.is_file()
}

/// 语音探测的原始结论。与 `SpeechHealth` 同构，但不依赖 services 模块的具体类型，
/// 因此「结论映射」可以脱离 Tauri 与真实子进程单测。
#[derive(Debug, Clone, Default)]
pub struct SpeechProbe {
    pub installed: bool,
    pub reachable: bool,
    pub capable: bool,
    pub detail: String,
}

impl SpeechProbe {
    /// 探测没在预算内完成：不能写成「没装」，也不能写成「可用」
    pub fn not_probed(detail: impl Into<String>) -> Self {
        Self {
            installed: false,
            reachable: false,
            capable: false,
            detail: detail.into(),
        }
    }
}

impl From<crate::services::speech::SpeechHealth> for SpeechProbe {
    fn from(health: crate::services::speech::SpeechHealth) -> Self {
        Self {
            installed: health.installed,
            reachable: health.reachable,
            capable: health.capable,
            detail: health.detail,
        }
    }
}

/// 一次健康探测的原始输入。抽成结构体是为了让「结论映射」可以脱离 Tauri 单测。
pub struct ProbeInput {
    pub lm: crate::services::lm_studio::Probe,
    pub es_path: Option<PathBuf>,
    pub es_reachable: bool,
    pub es_probe_error: Option<String>,
    pub conn: crate::models::MusicConnection,
    pub speech: SpeechProbe,
    pub has_png: bool,
    pub has_model: bool,
    pub checked_at: i64,
}

/// 把探测原始值映射成对外结论。
///
/// 硬规则：`health=ready` 必须同时满足 reachable 与 capable。
/// 「找到 es.exe」「sidecar 文件存在」都不够——那只是 installed（Q06）。
pub fn compose_status(input: &ProbeInput) -> Vec<crate::models::ServiceStatus> {
    let lm = &input.lm;
    let es = &input.es_path;
    let conn = &input.conn;

    let lm_status = crate::models::ServiceStatus {
        id: "lmstudio".into(),
        name: if lm.model_ids.as_ref().is_some_and(|ids| ids.iter().any(|i| i == crate::services::llm_host::ALIAS)) {
            "本地模型（内置）".into()
        } else {
            "本地模型（LM Studio）".into()
        },
        health: if lm.model_loaded {
            "ready"
        } else if lm.connected {
            "unverified"
        } else {
            "offline"
        }
        .into(),
        installed: lm.connected,
        reachable: lm.connected,
        capable: lm.model_loaded,
        checked_at: input.checked_at,
        detail: lm.detail.clone(),
    };

    let es_status = crate::models::ServiceStatus {
        id: "everything".into(),
        name: "Everything 索引".into(),
        health: if input.es_reachable {
            "ready"
        } else if es.is_some() || input.es_probe_error.is_some() {
            // 装了但查不到：客户端没运行，或索引正在重建
            "unverified"
        } else {
            "not-installed"
        }
        .into(),
        installed: es.is_some(),
        reachable: input.es_reachable,
        capable: input.es_reachable,
        checked_at: input.checked_at,
        detail: if let Some(error) = &input.es_probe_error {
            format!("Everything 健康探测未完成：{error}")
        } else {
            match (es, input.es_reachable) {
            (None, _) => "未找到 es.exe：请安装 Everything 或填写 CLI 路径".into(),
            (Some(p), true) => format!("{} · 查询可用", p.display()),
            (Some(p), false) => format!(
                "{} · 健康探测没有命中 desktop.ini；索引范围或覆盖状态未知",
                p.display()
            ),
            }
        },
    };

    let music_status = crate::models::ServiceStatus {
        id: "qqmusic".into(),
        name: "QQ 音乐客户端".into(),
        health: if conn.connected { "ready" } else { "offline" }.into(),
        installed: conn.connected,
        reachable: conn.connected,
        capable: conn.connected,
        checked_at: input.checked_at,
        detail: format!(
            "{}｜曲目顺序已验证：{}",
            conn.message,
            if conn.order_verified { "是" } else { "否" }
        ),
    };

    let asr_status = crate::models::ServiceStatus {
        id: "asr".into(),
        // 名字必须限定范围：这里只说「文件转写引擎」，不代表能按住说话
        name: "语音转写引擎（文件）".into(),
        // 握手成功只说明进程在；模型加载了才叫 capable（N4.1 起有真实 health）
        health: if input.speech.capable {
            "ready"
        } else if input.speech.reachable {
            "unverified"
        } else if input.speech.installed {
            "offline"
        } else {
            "not-installed"
        }
        .into(),
        installed: input.speech.installed,
        reachable: input.speech.reachable,
        capable: input.speech.capable,
        checked_at: input.checked_at,
        detail: input.speech.detail.clone(),
    };

    let live2d_status = crate::models::ServiceStatus {
        id: "live2d".into(),
        name: "Live2D 角色".into(),
        // 有模型也只到 unverified：渲染器没接，不能说可用
        health: "unverified".into(),
        installed: input.has_png || input.has_model,
        reachable: true,
        capable: input.has_model,
        checked_at: input.checked_at,
        detail: if input.has_model {
            "找到模型文件，但渲染器尚未接入".into()
        } else if input.has_png {
            "静态立绘占位，无 Live2D 模型".into()
        } else {
            "未找到角色资源".into()
        },
    };

    vec![lm_status, es_status, music_status, asr_status, live2d_status]
}

/// 服务健康检查：并行探测，彼此独立超时，结果缓存 4 秒（Q06）。
///
/// 旧实现的问题：LM Studio 串行阻塞其它项（最多 60s）、找到 es.exe 就标 ready、
/// QQ 音乐硬编码 offline、ASR 只看 exe 在不在。现在把「装没装 / 连不连得上 / 真能不能用」
/// 分成 installed / reachable / capable 三个依据，`health` 只作汇总结论。
pub async fn service_status(app: &AppHandle, force: bool) -> Vec<crate::models::ServiceStatus> {
    if !force {
        // 缓存命中就直接返回；锁与 State 的守卫都收在表达式内，避免跨作用域借用
        let state = app.state::<AppState>();
        let hit = state
            .health
            .lock()
            .ok()
            .and_then(|cache| {
                cache
                    .as_ref()
                    .filter(|(at, _)| at.elapsed() < HEALTH_TTL)
                    .map(|(_, list)| list.clone())
            });
        if let Some(list) = hit {
            return list;
        }
    }

    let settings = settings_of(app);

    // 三项并行：任何一项慢都不该拖住另外两项。
    // 用 spawn 而不是 join!：tokio 的 macros feature 没开，且这里只依赖 Send + 'static。
    // 内置模型开着时探测内置端点（不在这里拉起它：健康检查不该触发 3 GB 的加载）
    let lm_eff = app.state::<AppState>().lm_settings();
    let (endpoint, model, timeout) = (
        lm_eff.endpoint.clone(),
        lm_eff.model_id.clone(),
        settings.lm_studio.timeout_ms.min(5_000),
    );
    let lm_task = tauri::async_runtime::spawn(async move {
        crate::services::lm_studio::probe(&endpoint, &model, timeout).await
    });

    let configured_es = settings.everything.es_path.clone();
    let es_task = tauri::async_runtime::spawn(async move {
        let deadline = Instant::now() + HEALTH_ES_BUDGET;
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let submitted = everything::submit_blocking(move || {
            let result = match everything::resolve_es_until(&configured_es, deadline) {
                Ok(Some(path)) => match everything::canary(&path, deadline) {
                    Ok(reachable) => (Some(path), reachable, None),
                    Err(error) => (Some(path), false, Some(error.to_string())),
                },
                Ok(None) => (None, false, None),
                Err(error) => (None, false, Some(error.to_string())),
            };
            let _ = result_tx.try_send(result);
        });
        if let Err(error) = submitted {
            return (None, false, Some(error.to_string()));
        }
        loop {
            match result_rx.try_recv() {
                Ok(result) => return result,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return (None, false, Some("健康探测 worker 已退出".into()))
                }
                Err(mpsc::TryRecvError::Empty) if Instant::now() >= deadline => {
                    return (
                        None,
                        false,
                        Some("健康探测达到 2 秒预算；后台文件 I/O 未被取消".into()),
                    )
                }
                Err(mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    });

    let conn = music::connection().await;

    // 语音探测会启动/握手 sidecar（Python 冷启动可能 1–2 秒），放到阻塞线程里，
    // 并给状态面板一个独立预算：超时就如实写「未完成」，不拖住其它三项。
    let speech_task = {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let dir = app.path().resource_dir().ok();
            app.state::<AppState>().speech.health(dir.as_deref(), force)
        })
    };

    let lm = lm_task.await.unwrap_or(crate::services::lm_studio::Probe {
        model_ids: None,
        effective_model: None,
        connected: false,
        model_loaded: false,
        detail: "LM Studio 探测任务失败".into(),
    });
    let (es, es_reachable, es_probe_error) = es_task
        .await
        .unwrap_or((None, false, Some("健康探测任务失败".into())));
    let speech = match tokio::time::timeout(HEALTH_SPEECH_BUDGET, speech_task).await {
        Ok(Ok(health)) => SpeechProbe::from(health),
        Ok(Err(error)) => SpeechProbe::not_probed(format!("语音探测任务失败：{error}")),
        Err(_) => SpeechProbe::not_probed(
            "语音 sidecar 在 3 秒预算内没有完成握手；后台仍可能正在启动",
        ),
    };
    let checked_at = now_ms();

    let has_png = resource_exists(app, "character.png");
    let has_model = resource_exists(app, "live2d/model3.json");

    let input = ProbeInput {
        lm,
        es_path: es,
        es_reachable,
        es_probe_error,
        conn,
        speech,
        has_png,
        has_model,
        checked_at,
    };
    let list = compose_status(&input);
    if let Ok(mut cache) = app.state::<AppState>().health.lock() {
        *cache = Some((Instant::now(), list.clone()));
    }
    list
}

/// 显存预算：必须真实测量后才返回 measured=true。
/// 这里不做估算，避免把「模型文件 2.5GB」当成运行时显存。
pub fn vram_budget() -> crate::models::VramBudget {
    crate::models::VramBudget {
        used_mib: 0,
        // 方案 V2 的硬上限是 4 GB（十进制）≈ 3.73 GiB = 3815 MiB
        limit_mib: 3815,
        measured: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    struct TemporaryQ08Fixture(Option<PathBuf>);

    #[cfg(windows)]
    impl TemporaryQ08Fixture {
        fn create() -> Self {
            let path = std::env::temp_dir().join(format!(
                "qdc-q08-live-{}",
                Uuid::new_v4().simple()
            ));
            std::fs::create_dir(&path).expect("创建 Q08 合成临时目录");
            Self(Some(path))
        }

        fn path(&self) -> &Path {
            self.0.as_deref().expect("测试夹具目录已清理")
        }

        fn cleanup(&mut self) -> std::io::Result<()> {
            let Some(path) = self.0.take() else {
                return Ok(());
            };
            let raw = path.to_string_lossy();
            let delete_path = to_extended_path(raw.as_ref())
                .map(PathBuf::from)
                .unwrap_or_else(|| path.clone());
            match std::fs::remove_dir_all(delete_path) {
                Ok(()) => Ok(()),
                Err(error) => {
                    self.0 = Some(path);
                    Err(error)
                }
            }
        }
    }

    #[cfg(windows)]
    impl Drop for TemporaryQ08Fixture {
        fn drop(&mut self) {
            let _ = self.cleanup();
        }
    }

    #[cfg(windows)]
    fn search_until_fixture(
        es: &Path,
        terms: &[String],
        expected_name: &str,
    ) -> Vec<PathBuf> {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let paths = everything::search(
                es,
                terms,
                20,
                Instant::now() + Duration::from_secs(3),
            )
            .expect("运行中的 Everything 应完成合成关键词查询");
            if paths.iter().any(|path| {
                path.file_name().and_then(|name| name.to_str()) == Some(expected_name)
            }) || Instant::now() >= end
            {
                return paths;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    #[cfg(windows)]
    fn normalized_windows_path(path: &Path) -> String {
        let raw = path.to_string_lossy().replace('/', "\\");
        let normalized_prefix = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            raw
        };
        normalized_prefix
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }

    #[cfg(windows)]
    fn is_expected_fixture_path(candidate: &Path, expected: &Path) -> bool {
        candidate
            .file_name()
            .zip(expected.file_name())
            .is_some_and(|(candidate, expected)| {
                candidate
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected.to_string_lossy())
            })
            && candidate
                .parent()
                .zip(expected.parent())
                .is_some_and(|(candidate, expected)| {
                    normalized_windows_path(candidate) == normalized_windows_path(expected)
                })
            && normalized_windows_path(candidate) == normalized_windows_path(expected)
    }

    #[cfg(windows)]
    fn assert_fixture_path(candidate: &Path, expected: &Path) {
        assert!(
            candidate
                .file_name()
                .zip(expected.file_name())
                .is_some_and(|(candidate, expected)| candidate
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected.to_string_lossy())),
            "候选文件名必须匹配合成夹具（Windows 忽略大小写）"
        );
        assert_eq!(
            candidate.parent().map(normalized_windows_path),
            expected.parent().map(normalized_windows_path),
            "候选父目录必须是本次合成夹具目录"
        );
        assert_eq!(
            normalized_windows_path(candidate),
            normalized_windows_path(expected),
            "完整候选路径必须与本次合成夹具一致"
        );
    }

    fn probe_input() -> ProbeInput {
        ProbeInput {
            lm: crate::services::lm_studio::Probe {
                model_ids: None,
                effective_model: None,
                connected: false,
                model_loaded: false,
                detail: "未连接".into(),
            },
            es_path: None,
            es_reachable: false,
            es_probe_error: None,
            conn: crate::models::MusicConnection {
                connected: false,
                order_verified: false,
                message: "未连接".into(),
                client_version: None,
                account_masked: None,
            },
            speech: SpeechProbe::default(),
            has_png: false,
            has_model: false,
            checked_at: 1_700_000_000_000,
        }
    }

    #[test]
    fn metadata_deadline_keeps_completed_candidate_and_excludes_late_candidate_from_index() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let paths = vec![
            PathBuf::from(r"C:\fixture\a.txt"),
            PathBuf::from(r"\\offline\share\b.txt"),
        ];
        let (tx, rx) = mpsc::sync_channel(4);
        tx.send(SearchProgress::Listing {
            es: PathBuf::from(r"C:\Tools\es.exe"),
            paths: paths.clone(),
        })
        .unwrap();
        tx.send(SearchProgress::Candidate {
            index: 0,
            result: Ok(FileHit {
                id: "a".into(),
                name: "a.txt".into(),
                path: paths[0].to_string_lossy().to_string(),
                extension: "txt".into(),
                modified_at: Some(1),
                size_bytes: Some(1),
                kind: "file".into(),
                demo: false,
            }),
        })
        .unwrap();

        // 以未返回模拟一个卡在 UNC metadata 的替身；真实系统 I/O 不可取消。
        let late_tx = tx.clone();
        let late_path = paths[1].to_string_lossy().to_string();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            let _ = late_tx.send(SearchProgress::Candidate {
                index: 1,
                result: Ok(FileHit {
                    id: "b".into(),
                    name: "b.txt".into(),
                    path: late_path,
                    extension: "txt".into(),
                    modified_at: Some(2),
                    size_bytes: Some(2),
                    kind: "file".into(),
                    demo: false,
                }),
            });
        });

        let collected = runtime.block_on(collect_search_progress(
            rx,
            Instant::now() + Duration::from_millis(50),
        ));
        late.join().unwrap();
        assert!(collected.deadline_elapsed);
        let (hits, issues) = assemble_candidates(
            &paths,
            &mut collected.candidates.clone(),
            collected.deadline_elapsed,
            collected.disconnected,
        );
        assert_eq!(hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].path, paths[1].to_string_lossy());
        assert_eq!(issues[0].code, "deadline_exceeded");

        let mut state = crate::state::SearchState::default();
        let revision = state.begin();
        assert!(state.accept(SearchSnapshot {
            request_id: "q08-deadline".into(),
            revision,
            query: "fixture".into(),
            hits,
            at: 0,
            demo: false,
            partial: true,
            issues,
            error: None,
            stale: false,
        }));
        assert!(state.lookup("a").is_some());
        assert!(state.lookup("b").is_none(), "晚到的 metadata 不能进入可信 ID 索引");
    }

    fn status_of<'a>(
        list: &'a [crate::models::ServiceStatus],
        id: &str,
    ) -> &'a crate::models::ServiceStatus {
        list.iter().find(|s| s.id == id).expect("缺少服务项")
    }

    #[test]
    fn ready_requires_reachable_not_just_installed() {
        let mut input = probe_input();
        input.es_path = Some(PathBuf::from(r"C:/Tools/es.exe"));
        input.es_reachable = false;
        let list = compose_status(&input);
        let es = status_of(&list, "everything");
        assert!(es.installed, "找到 es.exe 只能说明装了");
        assert!(!es.reachable);
        assert_ne!(es.health, "ready", "不能因为装了 exe 就标 ready");
        assert_eq!(es.health, "unverified");

        input.es_reachable = true;
        let list = compose_status(&input);
        assert_eq!(status_of(&list, "everything").health, "ready");
    }

    #[test]
    fn missing_exe_is_not_installed_not_unverified() {
        let list = compose_status(&probe_input());
        let es = status_of(&list, "everything");
        assert_eq!(es.health, "not-installed");
        assert!(es.detail.contains("未找到 es.exe"));
    }

    #[test]
    fn lm_connected_without_model_is_unverified() {
        let mut input = probe_input();
        input.lm = crate::services::lm_studio::Probe {
            model_ids: None,
            effective_model: None,
            connected: true,
            model_loaded: false,
            detail: "服务在跑但模型没加载".into(),
        };
        let list = compose_status(&input);
        let lm = status_of(&list, "lmstudio");
        assert_eq!(lm.health, "unverified");
        assert!(lm.reachable);
        assert!(!lm.capable, "模型没加载就不能算可用");
    }

    #[test]
    fn asr_requires_model_before_ready() {
        let mut input = probe_input();
        // 装了、也握手成功，但模型没加载：只能 unverified
        input.speech = SpeechProbe {
            installed: true,
            reachable: true,
            capable: false,
            detail: "sidecar 已连通，但不可转写：模型缺失".into(),
        };
        let list = compose_status(&input);
        let asr = status_of(&list, "asr");
        assert_eq!(asr.health, "unverified", "只有文件/进程不算能用");
        assert!(!asr.capable);
        assert!(asr.detail.contains("模型"));

        input.speech.capable = true;
        let list = compose_status(&input);
        assert_eq!(status_of(&list, "asr").health, "ready");
    }

    #[test]
    fn asr_without_sidecar_is_not_installed_and_timeout_is_not_installed_claim() {
        let list = compose_status(&probe_input());
        assert_eq!(status_of(&list, "asr").health, "not-installed");

        // 探测超时不能被写成「可离线使用」，也不能写成「没装」以外的成功态
        let mut input = probe_input();
        input.speech = SpeechProbe::not_probed("3 秒预算内没有完成握手");
        let list = compose_status(&input);
        let asr = status_of(&list, "asr");
        assert!(!asr.reachable);
        assert!(!asr.capable);
        assert!(asr.detail.contains("没有完成握手"));
    }

    #[test]
    fn checked_at_and_music_state_are_propagated() {
        let mut input = probe_input();
        input.conn = crate::models::MusicConnection {
            connected: true,
            order_verified: false,
            message: "已连接 1.2.3".into(),
            client_version: Some("1.2.3".into()),
            account_masked: None,
        };
        let list = compose_status(&input);
        let music = status_of(&list, "qqmusic");
        assert_eq!(music.health, "ready");
        assert!(music.detail.contains("曲目顺序已验证：否"));
        assert!(list.iter().all(|s| s.checked_at == input.checked_at));
    }

    #[test]
    fn live2d_never_claims_capable_without_renderer() {
        let mut input = probe_input();
        input.has_png = true;
        input.has_model = true;
        let list = compose_status(&input);
        let live2d = status_of(&list, "live2d");
        assert_eq!(live2d.health, "unverified");
        assert!(live2d.installed);
    }

    #[test]
    fn extended_path_handles_normal_drive() {
        let p = r"C:\Users\user\Documents\测试\深层报告.docx";
        let ext = to_extended_path(p).unwrap();
        assert_eq!(ext, format!(r"\\?\{}", p));
    }

    #[test]
    fn extended_path_handles_unc() {
        let p = r"\\server\share\文件.txt";
        assert_eq!(to_extended_path(p).unwrap(), r"\\?\UNC\server\share\文件.txt");
    }

    #[test]
    fn extended_path_keeps_existing_prefix() {
        let p = r"\\?\C:\already\prefixed.txt";
        assert_eq!(to_extended_path(p).unwrap(), p);
    }

    #[test]
    fn extended_path_converts_short_absolute_and_rejects_relative() {
        // 短绝对路径也转换；长度门槛在调用方（file_hit）
        assert_eq!(
            to_extended_path(r"C:\short.txt").unwrap(),
            r"\\?\C:\short.txt"
        );
        assert!(to_extended_path("relative/path/too/long/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.txt").is_none());
        assert!(to_extended_path("").is_none());
    }

    #[test]
    fn open_policy_blocks_executables_and_unknown_types() {
        assert!(open_policy("file", "pdf").is_ok());
        assert!(open_policy("file", "PDF").is_ok());
        assert!(open_policy("file", ".docx").is_ok());
        assert!(open_policy("folder", "").is_ok());

        // 可执行/脚本/快捷方式：直接拒绝，且原因要能读懂
        for ext in ["exe", "lnk", "bat", "ps1", "msi", "url", "js"] {
            let err = open_policy("file", ext).unwrap_err();
            assert!(err.contains("安全"), "{ext}: {err}");
        }
        // 未知类型也拒绝：白名单之外不猜测关联程序
        let err = open_policy("file", "qdcunknown").unwrap_err();
        assert!(err.contains("白名单"), "{err}");
    }

    #[test]
    fn open_scope_is_whole_disk_including_system_dirs() {
        // 产品决定（2026-11-07）：允许全盘打开，含系统目录。这条用例把决定钉住，
        // 避免以后有人"顺手"加回目录白名单而无人察觉。
        for path in [
            r"C:\Windows\System32\drivers\etc\hosts",
            r"C:\Windows\System32\notepad.exe",
            r"C:\Program Files\app\readme.txt",
            r"D:\资料\报告.pdf",
            r"\\server\share\共享\文件.txt",
        ] {
            assert_eq!(
                scope_allows(Path::new(path)).unwrap(),
                "whole-disk",
                "{path} 应按全盘策略放行目录范围"
            );
        }
    }

    #[test]
    fn open_scope_rejects_paths_that_cannot_name_a_file() {
        assert!(scope_allows(Path::new("")).is_err(), "空路径不能打开");
        assert!(scope_allows(Path::new("相对路径/报告.pdf")).is_err());
        assert!(scope_allows(Path::new("C:report.pdf")).is_err(), "驱动器相对路径也不算绝对");
    }

    #[test]
    fn system_dir_executable_is_still_denied_by_type_not_by_dir() {
        // 目录放开 ≠ 类型放开：系统目录里的 .exe 仍被类型闸门拦下，
        // 而同一目录下的 .txt/.log 可以打开——安全边界在"会不会执行"，不在"在哪"。
        let dir = Path::new(r"C:\Windows\System32\notepad.exe");
        assert!(scope_allows(dir).is_ok(), "目录范围允许");
        assert!(open_policy("file", "exe").is_err(), "类型闸门仍然拒绝");

        for ext in ["txt", "log", "pdf"] {
            assert!(open_policy("file", ext).is_ok(), "{ext} 在系统目录下也应可打开");
        }
        // 目录本身（folder）永远可打开：只浏览不执行
        assert!(open_policy("folder", "").is_ok());
    }

    #[test]
    fn date_requires_a_real_calendar_day() {
        assert_eq!(sanitize_date("2026-11-04").as_deref(), Some("2026-11-04"));
        assert_eq!(sanitize_date("  2024-02-29 ").as_deref(), Some("2024-02-29"));
        // 旧实现会放行这些
        assert!(sanitize_date("2026-02-31").is_none(), "2 月 31 日不存在");
        assert!(sanitize_date("2025-02-29").is_none(), "2025 不是闰年");
        assert!(sanitize_date("2026-04-31").is_none());
        assert!(sanitize_date("2026-13-01").is_none());
        assert!(sanitize_date("2026-00-10").is_none());
        assert!(sanitize_date("26-11-04").is_none());
        assert!(sanitize_date("2026/11/04").is_none());
        assert!(sanitize_date("2026-11-04 ext:txt").is_none());
    }

    /// 真机验证：QDC_LONGPATH_FIXTURE 指向一个 >260 字符的真实文件时
    /// （cargo test -- --ignored，需设环境变量），file_hit 必须拿到元数据。
    /// 默认忽略，避免依赖机器状态。
    #[test]
    #[ignore = "需要 QDC_LONGPATH_FIXTURE 指向真实长路径文件"]
    fn long_path_fixture_hit() {
        let Some(raw) = std::env::var_os("QDC_LONGPATH_FIXTURE") else {
            return;
        };
        let path = PathBuf::from(raw);
        assert!(path.to_string_lossy().chars().count() > 260, "夹具必须超过 260 字符");
        let hit = file_hit(&path).expect("file_hit 应通过 \\\\?\\ 前缀拿到长路径元数据");
        assert_eq!(hit.name, "深层报告.docx");
        assert_eq!(hit.extension, "docx");
        assert_eq!(hit.kind, "file");
        assert!(hit.size_bytes.unwrap_or(0) > 0);
    }

    /// Q08 真机回归：只搜本测试创建的唯一合成文件，默认忽略且要求额外显式 opt-in。
    /// 运行时设置 QDC_EVERYTHING_LIVE_OPT_IN=1 和 QDC_EVERYTHING_LIVE_ES=<真实 es.exe>，
    /// 然后 cargo test --lib executor::tests::q08_live_everything_synthetic_candidates -- --ignored。
    #[cfg(windows)]
    #[test]
    #[ignore = "真实集成用例：需要显式 opt-in、es.exe 和正在运行的 Everything 客户端"]
    fn q08_live_everything_synthetic_candidates() {
        assert_eq!(
            std::env::var("QDC_EVERYTHING_LIVE_OPT_IN").ok().as_deref(),
            Some("1"),
            "设置 QDC_EVERYTHING_LIVE_OPT_IN=1 才能运行真实索引查询"
        );
        let configured_es = PathBuf::from(
            std::env::var_os("QDC_EVERYTHING_LIVE_ES")
                .expect("QDC_EVERYTHING_LIVE_ES 必须指向现有 es.exe"),
        );
        assert!(configured_es.is_absolute() && configured_es.is_file());
        let es = everything::resolve_es_until(
            configured_es.to_string_lossy().as_ref(),
            Instant::now() + Duration::from_secs(3),
        )
        .expect("解析 es.exe 路径")
        .expect("必须找到 es.exe");
        assert_eq!(es, configured_es, "应使用显式指定的真实 CLI");

        let mut fixture = TemporaryQ08Fixture::create();
        let token = format!("QDCQ08{}", Uuid::new_v4().simple());
        let normal_name = format!("{token} 人工智能 回归样本.txt");
        let normal_path = fixture.path().join(&normal_name);
        std::fs::write(&normal_path, b"synthetic Q08 fixture only\n")
            .expect("创建仅含合成内容的中文空格样本");

        let normal_query = format!("{token} 人工智能 回归样本");
        let normal_terms = everything::split_terms(&normal_query);
        let normal_paths = search_until_fixture(&es, &normal_terms, &normal_name);
        let normal_matches: Vec<_> = normal_paths
            .iter()
            .filter(|path| is_expected_fixture_path(path, &normal_path))
            .collect();
        assert_eq!(normal_matches.len(), 1, "唯一的中文空格夹具应命中一次");

        let normal_candidate = normal_matches[0].as_path();
        assert_fixture_path(normal_candidate, &normal_path);
        let normal_hit = file_hit(normal_candidate).expect("命中路径应通过本地元数据核验");
        assert_eq!(normal_hit.name, normal_name);
        assert_eq!(normal_hit.extension, "txt");
        assert_eq!(normal_hit.kind, "file");
        assert!(!normal_hit.demo);
        assert!(normal_hit.size_bytes.unwrap_or(0) > 0);
        let mut candidate_results = vec![Some(Ok(normal_hit.clone()))];
        let (assembled, issues) = assemble_candidates(
            &[normal_candidate.to_path_buf()],
            &mut candidate_results,
            false,
            false,
        );
        assert!(issues.is_empty(), "已核验的本地夹具不能落入未验证问题列表");
        assert_eq!(assembled.len(), 1);

        let long_name = format!("{token}_LONG 长路径回归样本.txt");
        let mut long_directory = fixture.path().to_path_buf();
        for index in 0..4 {
            long_directory.push(format!("segment-{index}-{}", "层".repeat(48)));
        }
        let long_path = long_directory.join(&long_name);
        assert!(
            long_path.to_string_lossy().chars().count() > 260,
            "长路径夹具必须超过 MAX_PATH"
        );
        let extended_directory = to_extended_path(&long_directory.to_string_lossy())
            .expect("长目录必须能转为扩展路径");
        std::fs::create_dir_all(extended_directory).expect("创建扩展长度目录");
        let extended_file = to_extended_path(&long_path.to_string_lossy())
            .expect("长文件必须能转为扩展路径");
        std::fs::write(extended_file, b"synthetic long-path Q08 fixture\n")
            .expect("创建仅含合成内容的长路径样本");

        let long_query = format!("{token}_LONG 长路径回归样本");
        let long_terms = everything::split_terms(&long_query);
        let long_paths = search_until_fixture(&es, &long_terms, &long_name);
        let long_candidate = long_paths
            .iter()
            .find(|path| is_expected_fixture_path(path, &long_path))
            .expect("Everything 应返回超过 MAX_PATH 的本地合成夹具");
        assert_fixture_path(long_candidate, &long_path);
        let long_hit = file_hit(long_candidate).expect("长路径候选应通过扩展路径元数据核验");
        assert_eq!(long_hit.name, long_name);
        assert_eq!(long_hit.extension, "txt");
        assert!(long_hit.size_bytes.unwrap_or(0) > 0);

        let missing_query = format!("QDCQ08NOMATCH{}", Uuid::new_v4().simple());
        let missing_terms = everything::split_terms(&missing_query);
        let missing_paths = everything::search(
            &es,
            &missing_terms,
            20,
            Instant::now() + Duration::from_secs(3),
        )
        .expect("零命中查询必须是成功的空结果，而非 IPC 故障");
        assert!(missing_paths.is_empty(), "唯一未创建的合成 token 不应命中");

        // 把真实 provider 候选交给生产 SearchState：新零命中会清空可信索引，
        // 随后到达的旧快照不能把过期 ID 加回来。
        let mut trusted = crate::state::SearchState::default();
        let first_revision = trusted.begin();
        let first_snapshot = SearchSnapshot {
            request_id: "q08-live-hit".into(),
            revision: first_revision,
            query: normal_query,
            hits: assembled,
            partial: false,
            issues: Vec::new(),
            at: 0,
            demo: false,
            error: None,
            stale: false,
        };
        let trusted_id = normal_hit.id.clone();
        assert!(trusted.accept(first_snapshot.clone()));
        assert!(trusted.lookup(&trusted_id).is_some());

        let empty_revision = trusted.begin();
        assert!(trusted.accept(SearchSnapshot {
            request_id: "q08-live-empty".into(),
            revision: empty_revision,
            query: missing_query,
            hits: Vec::new(),
            partial: false,
            issues: Vec::new(),
            at: 0,
            demo: false,
            error: None,
            stale: false,
        }));
        assert!(trusted.lookup(&trusted_id).is_none());
        assert!(!trusted.accept(first_snapshot), "迟到的真实旧候选必须被拒绝");
        assert_eq!(trusted.snapshot_revision(), empty_revision);
        assert!(trusted.lookup(&trusted_id).is_none());

        fixture.cleanup().expect("清理本次临时合成夹具");
        assert!(fixture.0.is_none());
    }
}
