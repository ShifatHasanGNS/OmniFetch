#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod tokio_bridge;

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui::{
    App, AppContext, Application, Bounds, Context, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, WindowBounds, WindowOptions, div,
    prelude::*, px, rgb, size,
};
use omnifetch_core::{
    ContentFilter, DownloadRequest, EngineEvent, MediaCategory, PageScanMode, TaskId, TaskState,
};
use omnifetch_engine::{EngineConfig, OmniFetchEngine};
use tokio_bridge::{Tokio, init_tokio};

#[derive(Debug, Clone)]
struct TaskRow {
    id: TaskId,
    label: String,
    state: TaskState,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    speed_bytes_per_sec: u64,
    message: Option<String>,
}

struct OmniFetchApp {
    engine: OmniFetchEngine,
    output_dir: PathBuf,
    scan_mode: PageScanMode,
    selected_category: MediaCategory,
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
            output_dir,
            scan_mode: PageScanMode::Auto,
            selected_category: MediaCategory::All,
            tasks: Vec::new(),
            status_line:
                "Ready — copy any URL or page link and click Paste & Download or Scan Page.".into(),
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
                }
            }
            EngineEvent::Completed {
                task_id,
                output_path,
            } => {
                if let Some(row) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    row.state = TaskState::Completed;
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

    fn enqueue_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            self.status_line = "Clipboard is empty.".into();
            cx.notify();
            return;
        };
        let Some(text) = item.text() else {
            self.status_line = "Clipboard does not contain text.".into();
            cx.notify();
            return;
        };

        let urls: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToString::to_string)
            .collect();
        if urls.is_empty() {
            self.status_line = "No URLs found in clipboard.".into();
            cx.notify();
            return;
        }

        let engine = self.engine.clone();
        let output_dir = self.output_dir.clone();
        let requests: Vec<DownloadRequest> = urls
            .iter()
            .map(|url| DownloadRequest {
                url: url.clone(),
                output_dir: output_dir.clone(),
                filename_override: None,
                kind_hint: None,
                headers: BTreeMap::new(),
                proxy_url: None,
                connections_max: 8,
                speed_limit_bytes_per_second: None,
                post_process: Vec::new(),
                content_filter: None,
            })
            .collect();

        let labels = urls;
        let task = Tokio::spawn(cx, async move { engine.enqueue_bulk(requests).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(ids)) = task.await {
                let _ = this.update(cx, |app, cx| {
                    for (id, label) in ids.into_iter().zip(labels) {
                        app.tasks.insert(
                            0,
                            TaskRow {
                                id,
                                label,
                                state: TaskState::Queued,
                                downloaded_bytes: 0,
                                total_bytes: None,
                                speed_bytes_per_sec: 0,
                                message: None,
                            },
                        );
                    }
                    app.status_line = "Queued download(s) from clipboard.".into();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn scan_page_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(url) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
        else {
            self.status_line = "Copy a web-page URL to the clipboard first.".into();
            cx.notify();
            return;
        };

        let engine = self.engine.clone();
        let output_dir = self.output_dir.clone();
        let mode = self.scan_mode;
        let filter = ContentFilter {
            categories: vec![self.selected_category],
            ..Default::default()
        };

        self.status_line = format!("Scanning {url} ({mode:?})...");
        cx.notify();

        let task = Tokio::spawn(cx, async move {
            engine
                .scan_and_enqueue(&url, mode, filter, output_dir)
                .await
        });
        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(Ok((_scan_id, queued_ids))) => {
                        for id in queued_ids {
                            app.tasks.insert(
                                0,
                                TaskRow {
                                    id,
                                    label: format!("Scanned item {id}"),
                                    state: TaskState::Queued,
                                    downloaded_bytes: 0,
                                    total_bytes: None,
                                    speed_bytes_per_sec: 0,
                                    message: None,
                                },
                            );
                        }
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
}

impl Render for OmniFetchApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x111318))
            .text_color(rgb(0xF3F4F6))
            .p_4()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("OmniFetch"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9CA3AF))
                            .child(format!("Output: {}", self.output_dir.display())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(action_button(
                        "paste-dl",
                        "Paste & Download",
                        rgb(0x2563EB),
                        cx.listener(|this, _, _, cx| {
                            this.enqueue_from_clipboard(cx);
                        }),
                    ))
                    .child(action_button(
                        "scan-page",
                        "Scan Clipboard Page",
                        rgb(0x7C3AED),
                        cx.listener(|this, _, _, cx| {
                            this.scan_page_from_clipboard(cx);
                        }),
                    ))
                    .child(action_button(
                        "pick-dir",
                        "Choose Folder",
                        rgb(0x374151),
                        cx.listener(|this, _, _, cx| {
                            this.choose_output_folder(cx);
                        }),
                    ))
                    .child(action_button(
                        "toggle-mode",
                        match self.scan_mode {
                            PageScanMode::Auto => "Mode: Auto",
                            PageScanMode::SsrOnly => "Mode: SSR",
                            PageScanMode::CsrBrowser => "Mode: CSR",
                        },
                        rgb(0x1F2937),
                        cx.listener(|this, _, _, cx| {
                            this.scan_mode = match this.scan_mode {
                                PageScanMode::Auto => PageScanMode::SsrOnly,
                                PageScanMode::SsrOnly => PageScanMode::CsrBrowser,
                                PageScanMode::CsrBrowser => PageScanMode::Auto,
                            };
                            cx.notify();
                        }),
                    ))
                    .child(action_button(
                        "toggle-cat",
                        &format!("Filter: {:?}", self.selected_category),
                        rgb(0x1F2937),
                        cx.listener(|this, _, _, cx| {
                            this.selected_category = match this.selected_category {
                                MediaCategory::All => MediaCategory::Image,
                                MediaCategory::Image => MediaCategory::Video,
                                MediaCategory::Video => MediaCategory::Audio,
                                MediaCategory::Audio => MediaCategory::Document,
                                MediaCategory::Document => MediaCategory::Archive,
                                MediaCategory::Archive => MediaCategory::All,
                            };
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x1A1D24))
                    .text_xs()
                    .text_color(rgb(0xD1D5DB))
                    .child(self.status_line.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap_2()
                    .overflow_hidden()
                    .children(self.tasks.iter().map(render_task_row)),
            )
    }
}

fn action_button(
    id: &'static str,
    label: &str,
    bg_color: gpui::Rgba,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(bg_color)
        .text_sm()
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .on_click(on_click)
        .child(label.to_string())
}

fn render_task_row(row: &TaskRow) -> impl IntoElement {
    let pct = match row.total_bytes {
        Some(total) if total > 0 => {
            ((row.downloaded_bytes as f64 / total as f64) * 100.0).min(100.0)
        }
        _ => 0.0,
    };
    let stats_text = match row.total_bytes {
        Some(total) => format!(
            "{:.1}%  ({} / {} B)  {} B/s",
            pct, row.downloaded_bytes, total, row.speed_bytes_per_sec
        ),
        None => format!(
            "{} B  ({} B/s)",
            row.downloaded_bytes, row.speed_bytes_per_sec
        ),
    };

    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded_md()
        .bg(rgb(0x1A1D24))
        .border_1()
        .border_color(rgb(0x2A2F3A))
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(div().text_sm().child(row.label.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x93C5FD))
                        .child(row.state.to_string()),
                ),
        )
        .child(div().text_xs().text_color(rgb(0x9CA3AF)).child(stats_text))
        .when_some(row.message.as_ref(), |el, msg| {
            el.child(div().text_xs().text_color(rgb(0xA7F3D0)).child(msg.clone()))
        })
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

        let bounds = Bounds::centered(None, size(px(860.0), px(600.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(OmniFetchApp::new),
        )
        .expect("failed to open OmniFetch window");
    });
}
