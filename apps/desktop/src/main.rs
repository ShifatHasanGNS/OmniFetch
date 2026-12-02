#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod components;
#[cfg(target_os = "macos")]
mod mac_vibrancy;
mod theme;
mod tokio_bridge;

use std::collections::BTreeMap;
use std::path::PathBuf;

use components::{card, choice_chip, keycap, section_label, status_banner};
use gpui::{
    App, AppContext, Application, Bounds, Context, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use omnifetch_convert::FfmpegSidecar;
use omnifetch_core::{
    ContentFilter, DownloadRequest, EngineEvent, MediaCategory, PageScanMode, TaskId, TaskState,
};
use omnifetch_engine::{EngineConfig, OmniFetchEngine};
use omnifetch_extractor::YtDlpExtractor;
use omnifetch_scraper::discover_chromium_binary;
use theme::ThemeTokens;
use tokio_bridge::{Tokio, init_tokio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Downloads,
    PageScanner,
    Diagnostics,
}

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
    active_tab: NavTab,
    is_dark: bool,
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
            active_tab: NavTab::Downloads,
            is_dark: true,
            scan_mode: PageScanMode::Auto,
            selected_category: MediaCategory::All,
            tasks: Vec::new(),
            status_line:
                "Ready — copy any URL or web-page link and click Paste & Download or Scan Page."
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
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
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
                    app.active_tab = NavTab::Downloads;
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
            .w(px(210.0))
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
                            .child(div().text_xs().text_color(t.text_muted).child("Paste URL"))
                            .child(keycap(t, "⌘V")),
                    ),
            )
    }

    fn render_downloads_panel(&self, t: ThemeTokens, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        choice_chip(t, "paste-dl", "Paste & Download", true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.enqueue_from_clipboard(cx);
                            },
                        )),
                    )
                    .child(choice_chip(t, "pick-dir", "Choose Folder", false).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.choose_output_folder(cx);
                        }),
                    )),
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
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .overflow_hidden()
                    .children(self.tasks.iter().map(|row| {
                        let id = row.id;
                        let can_cancel = matches!(
                            row.state,
                            TaskState::Queued | TaskState::Probing | TaskState::Downloading
                        );
                        render_task_card(
                            t,
                            row,
                            can_cancel,
                            cx.listener(move |this, _, _, cx| {
                                this.cancel_task(id, cx);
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
            .child(
                choice_chip(
                    t,
                    "scan-clipboard",
                    "Scan Clipboard Page & Bulk Queue",
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.scan_page_from_clipboard(cx);
                })),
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
            .child(components::status_banner(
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
            .flex()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text)
            .child(self.render_sidebar(t, cx))
            .child(div().flex().flex_col().flex_1().p_5().pt_8().gap_4().child(
                match self.active_tab {
                    NavTab::Downloads => self.render_downloads_panel(t, cx).into_any_element(),
                    NavTab::PageScanner => self.render_scanner_panel(t, cx).into_any_element(),
                    NavTab::Diagnostics => self.render_diagnostics_panel(t).into_any_element(),
                },
            ))
    }
}

fn render_task_card(
    t: ThemeTokens,
    row: &TaskRow,
    can_cancel: bool,
    on_cancel: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let pct = match row.total_bytes {
        Some(total) if total > 0 => {
            ((row.downloaded_bytes as f64 / total as f64) * 100.0).min(100.0)
        }
        _ => 0.0,
    };
    let stats_text = match row.total_bytes {
        Some(total) => format!(
            "{:.1}%  •  {} / {} B  •  {} B/s",
            pct, row.downloaded_bytes, total, row.speed_bytes_per_sec
        ),
        None => format!(
            "{} B  •  {} B/s",
            row.downloaded_bytes, row.speed_bytes_per_sec
        ),
    };

    let state_color = match row.state {
        TaskState::Completed => t.success,
        TaskState::Failed => t.danger,
        TaskState::Paused | TaskState::WaitingAuth | TaskState::ExpiredUrl => t.warning,
        _ => t.accent_hover,
    };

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

        let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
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
            |_, cx| cx.new(OmniFetchApp::new),
        )
        .expect("failed to open OmniFetch window");

        #[cfg(target_os = "macos")]
        mac_vibrancy::apply_glossy_vibrancy(true);
    });
}
