#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod components;
#[cfg(target_os = "macos")]
mod mac_vibrancy;
mod theme;
mod tokio_bridge;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use components::{card, choice_chip, keycap, section_label, status_banner};
use gpui::{
    App, AppContext, Application, Bounds, Context, ExternalPaths, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, StatefulInteractiveElement, Styled,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, div,
    prelude::*, px, size,
};
use omnifetch_convert::FfmpegSidecar;
use omnifetch_core::{
    ContentFilter, DownloadRequest, EngineEvent, MediaCategory, PageScanMode, PostProcessStep,
    TaskId, TaskState,
};
use omnifetch_engine::{EngineConfig, OmniFetchEngine, start_rpc_server};
use omnifetch_extractor::{
    BrowserKind, NetscapeCookie, YtDlpExtractor, build_cookie_header, import_browser_cookies,
    parse_netscape_cookies,
};
use omnifetch_scraper::discover_chromium_binary;
use theme::ThemeTokens;
use tokio_bridge::{Tokio, init_tokio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Downloads,
    PageScanner,
    Settings,
    Diagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskFilterTab {
    All,
    Active,
    Completed,
    Failed,
}

#[derive(Debug, Clone)]
struct TaskRow {
    id: TaskId,
    label: String,
    request: DownloadRequest,
    state: TaskState,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    speed_bytes_per_sec: u64,
    eta_seconds: Option<u64>,
    output_path: Option<PathBuf>,
    message: Option<String>,
}

struct OmniFetchApp {
    engine: OmniFetchEngine,
    focus_handle: FocusHandle,
    output_dir: PathBuf,
    active_tab: NavTab,
    task_filter: TaskFilterTab,
    is_dark: bool,
    url_input: String,
    connections_max: u16,
    auto_extract_archive: bool,
    extract_mp3: bool,
    scan_mode: PageScanMode,
    selected_category: MediaCategory,
    min_bytes_filter: Option<u64>,
    imported_cookies: Vec<NetscapeCookie>,
    rpc_server_addr: Option<String>,
    rpc_handle: Option<tokio::task::JoinHandle<()>>,
    tasks: Vec<TaskRow>,
    status_line: String,
}

impl OmniFetchApp {
    fn new(cx: &mut Context<Self>) -> Self {
        let output_dir = default_downloads_dir();
        let engine = OmniFetchEngine::new(EngineConfig {
            default_output_dir: output_dir.clone(),
            ..Default::default()
        })
        .expect("failed to initialize OmniFetchEngine");

        let rx = engine.subscribe();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv_async().await {
                let _ = this.update(cx, |app, cx| {
                    app.handle_engine_event(event);
                    cx.notify();
                });
            }
        })
        .detach();

        Self {
            engine,
            focus_handle: cx.focus_handle(),
            output_dir,
            active_tab: NavTab::Downloads,
            task_filter: TaskFilterTab::All,
            is_dark: true,
            url_input: String::new(),
            connections_max: 8,
            auto_extract_archive: false,
            extract_mp3: false,
            scan_mode: PageScanMode::Auto,
            selected_category: MediaCategory::All,
            min_bytes_filter: None,
            imported_cookies: Vec::new(),
            rpc_server_addr: None,
            rpc_handle: None,
            tasks: Vec::new(),
            status_line: "Type or paste URL(s), drop a .torrent/.txt file, or scan a web page."
                .into(),
        }
    }

    fn theme(&self) -> ThemeTokens {
        if self.is_dark {
            ThemeTokens::dark()
        } else {
            ThemeTokens::light()
        }
    }

    fn handle_engine_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::StateChanged { task_id, to, .. } => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    row.state = to;
                }
            }
            EngineEvent::Progress(p) => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == p.task_id) {
                    row.downloaded_bytes = p.downloaded_bytes;
                    row.total_bytes = p.total_bytes;
                    row.speed_bytes_per_sec = p.speed_bytes_per_second;
                    row.eta_seconds = p.eta_seconds;
                }
            }
            EngineEvent::Completed {
                task_id,
                output_path,
            } => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    row.state = TaskState::Completed;
                    row.output_path = Some(PathBuf::from(&output_path));
                    row.message = Some(format!("Saved: {output_path}"));
                }
            }
            EngineEvent::Failed {
                task_id,
                error_message,
                ..
            } => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    row.state = TaskState::Failed;
                    row.message = Some(error_message);
                }
            }
            EngineEvent::PageScanDiscovered {
                matched_count,
                total_scanned_count,
                ..
            } => {
                self.status_line = format!(
                    "Page scan matched {matched_count} of {total_scanned_count} discovered resources."
                );
            }
            EngineEvent::PostProcessProgress {
                task_id,
                step_name,
                percent,
            } => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    row.message = Some(format!("{step_name}: {percent:.0}%"));
                }
            }
            EngineEvent::Warning { task_id, message } => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    row.message = Some(message);
                }
            }
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let cmd_or_ctrl = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;

        if cmd_or_ctrl && key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.url_input.push_str(text.trim());
                cx.notify();
            }
            return;
        }
        if cmd_or_ctrl && key == "o" {
            self.choose_output_folder(cx);
            return;
        }

        match key {
            "backspace" => {
                self.url_input.pop();
                cx.notify();
            }
            "escape" => {
                self.url_input.clear();
                cx.notify();
            }
            "enter" => {
                if self.active_tab == NavTab::PageScanner {
                    self.submit_scan(cx);
                } else {
                    self.submit_url_input(cx);
                }
            }
            _ => {
                if !cmd_or_ctrl
                    && let Some(ch) = &event.keystroke.key_char
                    && !ch.chars().any(char::is_control)
                {
                    self.url_input.push_str(ch);
                    cx.notify();
                }
            }
        }
    }

    fn handle_dropped_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let mut urls = Vec::new();
        for path in paths.paths() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if ext == "txt" {
                if let Ok(content) = std::fs::read_to_string(path) {
                    for line in content.lines() {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() && !trimmed.starts_with('#') {
                            urls.push(trimmed.to_string());
                        }
                    }
                }
            } else if matches!(ext.as_str(), "torrent" | "meta4" | "metalink") {
                urls.push(format!("file://{}", path.display()));
            }
        }
        if urls.is_empty() {
            self.status_line = "Drop a .txt URL list, .torrent, or .meta4/.metalink file.".into();
            cx.notify();
            return;
        }
        self.enqueue_urls(urls, cx);
    }

    fn import_from_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "URL Lists & Torrents",
                &["txt", "torrent", "meta4", "metalink"],
            )
            .pick_file()
        else {
            return;
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mut urls = Vec::new();
        if ext == "txt" {
            if let Ok(content) = std::fs::read_to_string(&path) {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && !trimmed.starts_with('#') {
                        urls.push(trimmed.to_string());
                    }
                }
            }
        } else {
            urls.push(format!("file://{}", path.display()));
        }
        if urls.is_empty() {
            self.status_line = format!("No valid URLs found in {}.", path.display());
            cx.notify();
            return;
        }
        self.enqueue_urls(urls, cx);
    }

    fn paste_into_input(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.url_input = text.trim().to_string();
            cx.notify();
        } else {
            self.status_line = "Clipboard does not contain text.".into();
            cx.notify();
        }
    }

    fn submit_url_input(&mut self, cx: &mut Context<Self>) {
        let source = if self.url_input.trim().is_empty() {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        } else {
            self.url_input.clone()
        };

        let urls: Vec<String> = source
            .lines()
            .flat_map(|l| l.split_whitespace())
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect();
        if urls.is_empty() {
            self.status_line = "Enter or paste at least one URL.".into();
            cx.notify();
            return;
        }
        self.url_input.clear();
        self.enqueue_urls(urls, cx);
    }

    fn enqueue_urls(&mut self, urls: Vec<String>, cx: &mut Context<Self>) {
        let mut post_process = Vec::new();
        if self.extract_mp3 {
            post_process.push(PostProcessStep::ExtractAudio {
                format: "mp3".into(),
                bitrate_kbps: Some(192),
                embed_thumbnail: false,
            });
        }
        if self.auto_extract_archive {
            post_process.push(PostProcessStep::ExtractArchive {
                delete_archive_after: false,
            });
        }

        let output_dir = self.output_dir.clone();
        let connections_max = self.connections_max;
        let cookies = &self.imported_cookies;
        let requests: Vec<DownloadRequest> = urls
            .iter()
            .map(|url| {
                let mut headers = BTreeMap::new();
                if let Ok(parsed) = url::Url::parse(url)
                    && let Some(host) = parsed.host_str()
                    && let Some(cookie_hdr) = build_cookie_header(cookies, host)
                {
                    headers.insert("Cookie".into(), cookie_hdr);
                }
                DownloadRequest {
                    url: url.clone(),
                    output_dir: output_dir.clone(),
                    filename_override: None,
                    kind_hint: None,
                    headers,
                    proxy_url: None,
                    connections_max,
                    speed_limit_bytes_per_second: None,
                    post_process: post_process.clone(),
                    content_filter: None,
                }
            })
            .collect();

        let labels = urls;
        let req_clones = requests.clone();
        let engine = self.engine.clone();
        let task = Tokio::spawn(cx, async move { engine.enqueue_bulk(requests).await });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(Ok(ids)) => {
                        let count = ids.len();
                        for ((id, label), req) in ids.into_iter().zip(labels).zip(req_clones) {
                            app.tasks.insert(
                                0,
                                TaskRow {
                                    id,
                                    label,
                                    request: req,
                                    state: TaskState::Queued,
                                    downloaded_bytes: 0,
                                    total_bytes: None,
                                    speed_bytes_per_sec: 0,
                                    eta_seconds: None,
                                    output_path: None,
                                    message: None,
                                },
                            );
                        }
                        app.active_tab = NavTab::Downloads;
                        app.status_line = format!("Queued {count} download(s).");
                    }
                    Ok(Err(err)) => app.status_line = format!("Queue error: {err}"),
                    Err(err) => app.status_line = format!("Task error: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_scan(&mut self, cx: &mut Context<Self>) {
        let raw = if self.url_input.trim().is_empty() {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        } else {
            self.url_input.clone()
        };
        let url = raw.trim().to_string();
        if url.is_empty() {
            self.status_line = "Enter or paste a web-page URL to scan.".into();
            cx.notify();
            return;
        }

        let engine = self.engine.clone();
        let output_dir = self.output_dir.clone();
        let mode = self.scan_mode;
        let filter = ContentFilter {
            categories: vec![self.selected_category],
            bytes_min: self.min_bytes_filter,
            ..Default::default()
        };

        self.status_line = format!("Scanning {url} ({mode:?})...");
        cx.notify();

        let scan_url = url.clone();
        let task = Tokio::spawn(cx, async move {
            engine
                .scan_and_enqueue(&scan_url, mode, filter, output_dir)
                .await
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(Ok((_scan_id, queued_ids))) => {
                        let out_dir = app.output_dir.clone();
                        for id in queued_ids {
                            app.tasks.insert(
                                0,
                                TaskRow {
                                    id,
                                    label: format!("Scanned item {id}"),
                                    request: DownloadRequest {
                                        url: url.clone(),
                                        output_dir: out_dir.clone(),
                                        filename_override: None,
                                        kind_hint: None,
                                        headers: BTreeMap::new(),
                                        proxy_url: None,
                                        connections_max: app.connections_max,
                                        speed_limit_bytes_per_second: None,
                                        post_process: Vec::new(),
                                        content_filter: None,
                                    },
                                    state: TaskState::Queued,
                                    downloaded_bytes: 0,
                                    total_bytes: None,
                                    speed_bytes_per_sec: 0,
                                    eta_seconds: None,
                                    output_path: None,
                                    message: None,
                                },
                            );
                        }
                        app.active_tab = NavTab::Downloads;
                    }
                    Ok(Err(err)) => {
                        app.status_line = format!("Scan failed: {err}");
                    }
                    Err(join_err) => {
                        app.status_line = format!("Scan task error: {join_err}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_task(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let task = Tokio::spawn(cx, async move { engine.cancel(task_id).await });
        cx.spawn(async move |this, cx| {
            let _ = task.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn pause_task(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let task = Tokio::spawn(cx, async move { engine.pause(task_id).await });
        cx.spawn(async move |this, cx| {
            let _ = task.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn resume_task(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let task = Tokio::spawn(cx, async move { engine.resume(task_id).await });
        cx.spawn(async move |this, cx| {
            let _ = task.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn import_cookies_from_browser(&mut self, browser: BrowserKind, cx: &mut Context<Self>) {
        match import_browser_cookies(browser, None) {
            Ok(cookies) => {
                let count = cookies.len();
                self.imported_cookies = cookies;
                self.status_line = format!("Imported {count} cookie(s) from {browser:?}.");
            }
            Err(err) => {
                self.status_line = format!("Cookie import failed: {err}");
            }
        }
        cx.notify();
    }

    fn load_cookies_txt(&mut self, cx: &mut Context<Self>) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Cookies File", &["txt"])
            .pick_file()
        else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let parsed = parse_netscape_cookies(&raw);
                let count = parsed.len();
                self.imported_cookies = parsed;
                self.status_line = format!("Loaded {count} cookie(s) from {}.", path.display());
            }
            Err(err) => {
                self.status_line = format!("Failed to read {}: {err}", path.display());
            }
        }
        cx.notify();
    }

    fn toggle_rpc_server(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.rpc_handle.take() {
            handle.abort();
            self.rpc_server_addr = None;
            self.status_line = "Stopped companion RPC server.".into();
            cx.notify();
            return;
        }

        let engine = self.engine.clone();
        let addr: std::net::SocketAddr = "127.0.0.1:6801".parse().expect("valid addr");
        let task = Tokio::spawn(
            cx,
            async move { start_rpc_server(engine, addr, None).await },
        );
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(Ok((bound, handle))) => {
                        app.rpc_server_addr = Some(bound.to_string());
                        app.rpc_handle = Some(handle);
                        app.status_line = format!("Companion RPC listening on http://{bound}");
                    }
                    Ok(Err(err)) => app.status_line = format!("RPC failed: {err}"),
                    Err(err) => app.status_line = format!("RPC task error: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn retry_task(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let Some(row) = self.tasks.iter().find(|t| t.id == task_id).cloned() else {
            return;
        };
        let engine = self.engine.clone();
        let req = row.request.clone();
        let task = Tokio::spawn(cx, async move { engine.enqueue(req).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(new_id)) = task.await {
                let _ = this.update(cx, |app, cx| {
                    app.tasks.insert(
                        0,
                        TaskRow {
                            id: new_id,
                            label: row.label,
                            request: row.request,
                            state: TaskState::Queued,
                            downloaded_bytes: 0,
                            total_bytes: None,
                            speed_bytes_per_sec: 0,
                            eta_seconds: None,
                            output_path: None,
                            message: None,
                        },
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn choose_output_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_directory(&self.output_dir)
            .pick_folder()
        {
            self.output_dir = folder;
            self.status_line = format!("Output folder: {}", self.output_dir.display());
            cx.notify();
        }
    }

    fn render_sidebar(&self, t: ThemeTokens, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(220.0))
            .h_full()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.border)
            .p_4()
            .pt_8()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(t.text)
                            .pb_2()
                            .child("OmniFetch"),
                    )
                    .child(section_label(t, "WORKSPACE"))
                    .child(
                        choice_chip(
                            t,
                            "nav-downloads",
                            format!("Downloads ({})", self.tasks.len()),
                            self.active_tab == NavTab::Downloads,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = NavTab::Downloads;
                            cx.notify();
                        })),
                    )
                    .child(
                        choice_chip(
                            t,
                            "nav-scanner",
                            "Page Scanner",
                            self.active_tab == NavTab::PageScanner,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = NavTab::PageScanner;
                            cx.notify();
                        })),
                    )
                    .child(
                        choice_chip(
                            t,
                            "nav-settings",
                            "Settings & Auth",
                            self.active_tab == NavTab::Settings,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = NavTab::Settings;
                            cx.notify();
                        })),
                    )
                    .child(
                        choice_chip(
                            t,
                            "nav-diag",
                            "Diagnostics",
                            self.active_tab == NavTab::Diagnostics,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_tab = NavTab::Diagnostics;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        choice_chip(
                            t,
                            "toggle-theme",
                            if self.is_dark {
                                "Theme: Dark"
                            } else {
                                "Theme: Light"
                            },
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.is_dark = !this.is_dark;
                            #[cfg(target_os = "macos")]
                            mac_vibrancy::apply_glossy_vibrancy(this.is_dark);
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_xs().text_color(t.text_muted).child("Paste"))
                            .child(keycap(t, "⌘V")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_xs().text_color(t.text_muted).child("Folder"))
                            .child(keycap(t, "⌘O")),
                    ),
            )
    }

    fn render_url_input_bar(
        &self,
        t: ThemeTokens,
        placeholder: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let display_text = if self.url_input.is_empty() {
            placeholder.to_string()
        } else {
            self.url_input.clone()
        };
        let text_color = if self.url_input.is_empty() {
            t.text_muted
        } else {
            t.text
        };

        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("url-input-box")
                    .flex_1()
                    .px_3p5()
                    .py_2()
                    .rounded_lg()
                    .bg(t.surface_raised)
                    .border_1()
                    .border_color(t.border_strong)
                    .text_sm()
                    .text_color(text_color)
                    .cursor_text()
                    .on_click(cx.listener(|this, _, window, _| {
                        window.focus(&this.focus_handle);
                    }))
                    .child(display_text),
            )
            .child(
                choice_chip(t, "paste-input", "Paste", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.paste_into_input(cx);
                    },
                )),
            )
            .child(
                choice_chip(t, "clear-input", "Clear", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.url_input.clear();
                        cx.notify();
                    },
                )),
            )
    }

    fn render_downloads_panel(&self, t: ThemeTokens, cx: &mut Context<Self>) -> impl IntoElement {
        let visible_tasks: Vec<&TaskRow> = self
            .tasks
            .iter()
            .filter(|row| match self.task_filter {
                TaskFilterTab::All => true,
                TaskFilterTab::Active => matches!(
                    row.state,
                    TaskState::Queued
                        | TaskState::Probing
                        | TaskState::Downloading
                        | TaskState::PostProcessing
                ),
                TaskFilterTab::Completed => row.state == TaskState::Completed,
                TaskFilterTab::Failed => {
                    matches!(row.state, TaskState::Failed | TaskState::Cancelled)
                }
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .child(
                card(t)
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(self.render_url_input_bar(
                        t,
                        "Type or paste URL(s) (HTTP, HLS, DASH, Magnet, FTP, YouTube) and press Enter...",
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                choice_chip(t, "submit-dl", "Download", true).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.submit_url_input(cx);
                                    }),
                                ),
                            )
                            .child(
                                choice_chip(t, "import-file", "Import .txt / .torrent", false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.import_from_file(cx);
                                    })),
                            )
                            .child(
                                choice_chip(t, "pick-dir", "Choose Folder", false).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.choose_output_folder(cx);
                                    }),
                                ),
                            )
                            .child(
                                choice_chip(t, "open-dir", "Open Output", false).on_click(
                                    cx.listener(|this, _, _, _| {
                                        open_path_in_os(&this.output_dir);
                                    }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(section_label(t, "CONNECTIONS:"))
                            .children([1u16, 4, 8, 16].into_iter().map(|n| {
                                choice_chip(
                                    t,
                                    format!("conn-{n}"),
                                    format!("{n}x"),
                                    self.connections_max == n,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.connections_max = n;
                                    cx.notify();
                                }))
                            }))
                            .child(
                                choice_chip(
                                    t,
                                    "opt-extract",
                                    "Auto-Extract Archive",
                                    self.auto_extract_archive,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.auto_extract_archive = !this.auto_extract_archive;
                                    cx.notify();
                                })),
                            )
                            .child(
                                choice_chip(t, "opt-mp3", "Extract MP3", self.extract_mp3)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.extract_mp3 = !this.extract_mp3;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(status_banner(
                t.surface,
                t.border,
                t.text_muted,
                self.status_line.clone(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .children([
                                (TaskFilterTab::All, "All"),
                                (TaskFilterTab::Active, "Active"),
                                (TaskFilterTab::Completed, "Completed"),
                                (TaskFilterTab::Failed, "Failed"),
                            ]
                            .into_iter()
                            .map(|(tab, label)| {
                                choice_chip(
                                    t,
                                    format!("filter-{label}"),
                                    label,
                                    self.task_filter == tab,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.task_filter = tab;
                                    cx.notify();
                                }))
                            })),
                    )
                    .child(
                        choice_chip(t, "clear-finished", "Clear Finished", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.tasks.retain(|row| {
                                    !matches!(
                                        row.state,
                                        TaskState::Completed
                                            | TaskState::Failed
                                            | TaskState::Cancelled
                                    )
                                });
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .overflow_hidden()
                    .children(visible_tasks.into_iter().map(|row| {
                        let id = row.id;
                        let can_pause = matches!(
                            row.state,
                            TaskState::Queued | TaskState::Probing | TaskState::Downloading
                        );
                        let can_resume = row.state == TaskState::Paused;
                        let can_cancel = matches!(
                            row.state,
                            TaskState::Queued
                                | TaskState::Probing
                                | TaskState::Downloading
                                | TaskState::Paused
                        );
                        let can_retry =
                            matches!(row.state, TaskState::Failed | TaskState::Cancelled);
                        let reveal_path = row.output_path.clone();

                        render_task_card(
                            t,
                            row,
                            can_pause,
                            can_resume,
                            can_cancel,
                            can_retry,
                            cx.listener(move |this, _, _, cx| this.pause_task(id, cx)),
                            cx.listener(move |this, _, _, cx| this.resume_task(id, cx)),
                            cx.listener(move |this, _, _, cx| this.cancel_task(id, cx)),
                            cx.listener(move |this, _, _, cx| this.retry_task(id, cx)),
                            cx.listener(move |_, _, _, _| {
                                if let Some(path) = &reveal_path {
                                    reveal_in_file_manager(path);
                                }
                            }),
                        )
                    })),
            )
    }

    fn render_scanner_panel(&self, t: ThemeTokens, cx: &mut Context<Self>) -> impl IntoElement {
        card(t)
            .flex()
            .flex_col()
            .gap_4()
            .child(section_label(t, "WEB-PAGE URL"))
            .child(self.render_url_input_bar(
                t,
                "Type or paste any SSR or CSR web-page URL to scan...",
                cx,
            ))
            .child(section_label(t, "RENDER MODE (SSR / CSR)"))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        choice_chip(t, "mode-auto", "Auto", self.scan_mode == PageScanMode::Auto)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scan_mode = PageScanMode::Auto;
                                cx.notify();
                            })),
                    )
                    .child(
                        choice_chip(
                            t,
                            "mode-ssr",
                            "SSR Only",
                            self.scan_mode == PageScanMode::SsrOnly,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scan_mode = PageScanMode::SsrOnly;
                            cx.notify();
                        })),
                    )
                    .child(
                        choice_chip(
                            t,
                            "mode-csr",
                            "CSR Browser",
                            self.scan_mode == PageScanMode::CsrBrowser,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scan_mode = PageScanMode::CsrBrowser;
                            cx.notify();
                        })),
                    ),
            )
            .child(section_label(t, "CONTENT TYPE FILTER"))
            .child(
                div().flex().flex_wrap().gap_2().children(
                    [
                        (MediaCategory::All, "All"),
                        (MediaCategory::Image, "Images"),
                        (MediaCategory::Video, "Videos"),
                        (MediaCategory::Audio, "Audio"),
                        (MediaCategory::Document, "Documents"),
                        (MediaCategory::Archive, "Archives"),
                    ]
                    .into_iter()
                    .map(|(cat, label)| {
                        choice_chip(
                            t,
                            format!("cat-{label}"),
                            label,
                            self.selected_category == cat,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_category = cat;
                            cx.notify();
                        }))
                    }),
                ),
            )
            .child(section_label(t, "MINIMUM FILE SIZE"))
            .child(
                div().flex().flex_wrap().gap_2().children(
                    [
                        (None, "Any Size"),
                        (Some(100 * 1024), "> 100 KB"),
                        (Some(1024 * 1024), "> 1 MB"),
                        (Some(10 * 1024 * 1024), "> 10 MB"),
                    ]
                    .into_iter()
                    .map(|(min_b, label)| {
                        choice_chip(
                            t,
                            format!("size-{label}"),
                            label,
                            self.min_bytes_filter == min_b,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.min_bytes_filter = min_b;
                            cx.notify();
                        }))
                    }),
                ),
            )
            .child(
                choice_chip(t, "scan-submit", "Scan Page & Bulk Queue", true).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.submit_scan(cx);
                    }),
                ),
            )
    }

    fn render_settings_panel(&self, t: ThemeTokens, cx: &mut Context<Self>) -> impl IntoElement {
        let rpc_label = match &self.rpc_server_addr {
            Some(addr) => format!("Stop Companion RPC ({addr})"),
            None => "Start Companion RPC (127.0.0.1:6801)".to_string(),
        };

        card(t)
            .flex()
            .flex_col()
            .gap_4()
            .child(section_label(t, "BROWSER COOKIES & AUTH"))
            .child(status_banner(
                t.surface_raised,
                t.border,
                t.text_muted,
                format!("Loaded cookies in memory: {}", self.imported_cookies.len()),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        choice_chip(t, "cookie-chrome", "Import Chrome", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.import_cookies_from_browser(BrowserKind::Chrome, cx);
                            }),
                        ),
                    )
                    .child(
                        choice_chip(t, "cookie-firefox", "Import Firefox", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.import_cookies_from_browser(BrowserKind::Firefox, cx);
                            }),
                        ),
                    )
                    .child(
                        choice_chip(t, "cookie-brave", "Import Brave", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.import_cookies_from_browser(BrowserKind::Brave, cx);
                            }),
                        ),
                    )
                    .child(
                        choice_chip(t, "cookie-edge", "Import Edge", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.import_cookies_from_browser(BrowserKind::Edge, cx);
                            },
                        )),
                    )
                    .child(
                        choice_chip(t, "cookie-txt", "Load cookies.txt", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.load_cookies_txt(cx);
                            }),
                        ),
                    ),
            )
            .child(section_label(t, "BROWSER EXTENSION COMPANION RPC"))
            .child(
                choice_chip(t, "toggle-rpc", rpc_label, self.rpc_server_addr.is_some()).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.toggle_rpc_server(cx);
                    }),
                ),
            )
    }

    fn render_diagnostics_panel(&self, t: ThemeTokens) -> impl IntoElement {
        let ffmpeg_status = FfmpegSidecar::discover(None)
            .map(|f| format!("OK ({})", f.executable().display()))
            .unwrap_or_else(|_| "Missing".into());
        let ytdlp_status = YtDlpExtractor::new(PathBuf::from("."))
            .discover_binary()
            .map(|p| format!("OK ({})", p.display()))
            .unwrap_or_else(|_| "Missing".into());
        let chrome_status = discover_chromium_binary()
            .map(|p| format!("OK ({})", p.display()))
            .unwrap_or_else(|_| "Missing".into());

        card(t)
            .flex()
            .flex_col()
            .gap_3()
            .child(section_label(t, "ENVIRONMENT & SIDECARS"))
            .child(status_banner(
                t.surface_raised,
                t.border,
                t.text,
                format!("Output Dir: {}", self.output_dir.display()),
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(t.text)
                    .child(format!("ffmpeg: {ffmpeg_status}")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(t.text)
                    .child(format!("yt-dlp: {ytdlp_status}")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(t.text)
                    .child(format!("chromium: {chrome_status}")),
            )
    }
}

impl Render for OmniFetchApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme();

        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.handle_dropped_paths(paths, cx);
            }))
            .flex()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text)
            .child(self.render_sidebar(t, cx))
            .child(div().flex().flex_col().flex_1().p_5().pt_8().gap_4().child(
                match self.active_tab {
                    NavTab::Downloads => self.render_downloads_panel(t, cx).into_any_element(),
                    NavTab::PageScanner => self.render_scanner_panel(t, cx).into_any_element(),
                    NavTab::Settings => self.render_settings_panel(t, cx).into_any_element(),
                    NavTab::Diagnostics => self.render_diagnostics_panel(t).into_any_element(),
                },
            ))
    }
}

#[allow(clippy::too_many_arguments)]
fn render_task_card(
    t: ThemeTokens,
    row: &TaskRow,
    can_pause: bool,
    can_resume: bool,
    can_cancel: bool,
    can_retry: bool,
    on_pause: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_resume: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_retry: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_reveal: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let pct = match row.total_bytes {
        Some(total) if total > 0 => {
            ((row.downloaded_bytes as f64 / total as f64) * 100.0).min(100.0)
        }
        _ => 0.0,
    };
    let done_str = format_bytes(row.downloaded_bytes);
    let speed_str = format_bytes(row.speed_bytes_per_sec);
    let eta_str = row
        .eta_seconds
        .map(|s| format!("  •  ETA {s}s"))
        .unwrap_or_default();

    let stats_text = match row.total_bytes {
        Some(total) => format!(
            "{:.1}%  •  {} / {}  •  {}/s{}",
            pct,
            done_str,
            format_bytes(total),
            speed_str,
            eta_str
        ),
        None => format!("{done_str}  •  {speed_str}/s"),
    };

    let state_color = match row.state {
        TaskState::Completed => t.success,
        TaskState::Failed => t.danger,
        TaskState::Paused | TaskState::WaitingAuth | TaskState::ExpiredUrl => t.warning,
        _ => t.accent_hover,
    };

    let can_reveal = row.state == TaskState::Completed && row.output_path.is_some();

    card(t)
        .p_3p5()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(row.label.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(state_color)
                                .child(row.state.to_string()),
                        )
                        .when(can_reveal, |el| {
                            el.child(
                                div()
                                    .id(("reveal", row.id.0.as_u128() as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(t.accent_soft)
                                    .text_xs()
                                    .text_color(t.text)
                                    .cursor_pointer()
                                    .on_click(on_reveal)
                                    .child("Reveal"),
                            )
                        })
                        .when(can_retry, |el| {
                            el.child(
                                div()
                                    .id(("retry", row.id.0.as_u128() as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(t.warning_soft)
                                    .text_xs()
                                    .text_color(t.warning)
                                    .cursor_pointer()
                                    .on_click(on_retry)
                                    .child("Retry"),
                            )
                        })
                        .when(can_pause, |el| {
                            el.child(
                                div()
                                    .id(("pause", row.id.0.as_u128() as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(t.warning_soft)
                                    .text_xs()
                                    .text_color(t.warning)
                                    .cursor_pointer()
                                    .on_click(on_pause)
                                    .child("Pause"),
                            )
                        })
                        .when(can_resume, |el| {
                            el.child(
                                div()
                                    .id(("resume", row.id.0.as_u128() as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(t.success_soft)
                                    .text_xs()
                                    .text_color(t.success)
                                    .cursor_pointer()
                                    .on_click(on_resume)
                                    .child("Resume"),
                            )
                        })
                        .when(can_cancel, |el| {
                            el.child(
                                div()
                                    .id(("cancel", row.id.0.as_u128() as usize))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(t.danger_soft)
                                    .text_xs()
                                    .text_color(t.danger)
                                    .cursor_pointer()
                                    .on_click(on_cancel)
                                    .child("Cancel"),
                            )
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(6.0))
                .rounded_full()
                .bg(t.surface_raised)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative((pct / 100.0) as f32))
                        .bg(state_color),
                ),
        )
        .child(div().text_xs().text_color(t.text_muted).child(stats_text))
        .when_some(row.message.as_ref(), |el, msg| {
            el.child(div().text_xs().text_color(t.success).child(msg.clone()))
        })
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn open_path_in_os(path: &Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open")
        .args(["-R", &path.to_string_lossy()])
        .spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .spawn();
}

fn default_downloads_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .map(|home| home.join("Downloads").join("OmniFetch"))
        .unwrap_or_else(|| PathBuf::from("./downloads"))
}

fn main() {
    Application::new().run(|cx: &mut App| {
        init_tokio(cx);

        let bounds = Bounds::centered(None, size(px(1020.0), px(700.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Blurred,
                titlebar: Some(TitlebarOptions {
                    title: Some("OmniFetch".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let entity = cx.new(OmniFetchApp::new);
                let focus = entity.read(cx).focus_handle.clone();
                window.focus(&focus);
                entity
            },
        )
        .expect("failed to open OmniFetch window");

        #[cfg(target_os = "macos")]
        mac_vibrancy::apply_glossy_vibrancy(true);
    });
}
