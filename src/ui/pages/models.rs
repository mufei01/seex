//! The standalone model download page (`模型下载`): the collected LCSC part
//! numbers, each checked for an EasyEDA 3D model. A part with a model gets a
//! download button on the right; one without says it cannot be downloaded. The
//! model download folder sits at the very top, always visible above the list.

use std::path::Path;
use std::sync::Arc;

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::model_download::{self, ModelCheck, ModelDownload};
use crate::monitor::normalize_path_string;
use crate::part_metadata::PartMetadataStatus;
use crate::ui::app::{FileDialogKind, HintArea, InputSlot, SeexUi};
use crate::ui::locale::{self, Lang};
use crate::ui::{components, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;

impl SeexUi {
    pub(crate) fn models_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Newly collected part numbers start their check here. Results are
        // cached in `model_download` for the rest of the session, so coming
        // back to the page does not query every part again.
        self.ensure_model_checks();
        self.ensure_part_metadata();
        let part_info = self
            .part_metadata
            .lock()
            .map(|state| state.entries.clone())
            .unwrap_or_default();

        let (ids, download_directory) = self
            .state
            .lock()
            .map(|state| (state.get_unique_ids(), state.model_download_path.clone()))
            .unwrap_or_default();
        let download_directory = download_directory
            .trim()
            .trim_matches('"')
            .trim()
            .to_string();
        let entries = self
            .model_download
            .lock()
            .map(|state| state.entries.clone())
            .unwrap_or_default();

        let total = ids.len();
        let available = ids
            .iter()
            .filter(|id| {
                matches!(
                    entries.get(id.as_str()).map(|entry| &entry.check),
                    Some(ModelCheck::Available { .. })
                )
            })
            .count();
        let unavailable = ids
            .iter()
            .filter(|id| {
                matches!(
                    entries.get(id.as_str()).map(|entry| &entry.check),
                    Some(ModelCheck::Unavailable)
                )
            })
            .count();
        let failed = ids
            .iter()
            .filter(|id| {
                matches!(
                    entries.get(id.as_str()).map(|entry| &entry.check),
                    Some(ModelCheck::Failed(_))
                )
            })
            .count();
        let checking = total.saturating_sub(available + unavailable + failed);
        let downloading = ids
            .iter()
            .filter(|id| {
                matches!(
                    entries.get(id.as_str()).map(|entry| &entry.download),
                    Some(ModelDownload::Downloading)
                )
            })
            .count();
        let queued = ids
            .iter()
            .filter(|id| {
                matches!(
                    entries.get(id.as_str()).map(|entry| &entry.download),
                    Some(ModelDownload::Queued)
                )
            })
            .count();
        let downloaded = ids
            .iter()
            .filter(|id| {
                matches!(
                    entries.get(id.as_str()).map(|entry| &entry.download),
                    Some(ModelDownload::Done(path)) if Path::new(path).is_file()
                )
            })
            .count();

        let mut summary = match locale::lang() {
            Lang::En => format!("{available} downloadable · {unavailable} unavailable"),
            Lang::Zh => format!("可下载 {available} · 无法下载 {unavailable}"),
        };
        if downloading > 0 {
            summary.push_str(&match locale::lang() {
                Lang::En => format!(" · {downloading} downloading"),
                Lang::Zh => format!(" · {downloading} 下载中"),
            });
        }
        if queued > 0 {
            summary.push_str(&match locale::lang() {
                Lang::En => format!(" · {queued} queued"),
                Lang::Zh => format!(" · {queued} 排队中"),
            });
        }
        if downloaded > 0 {
            summary.push_str(&match locale::lang() {
                Lang::En => format!(" · {downloaded} downloaded"),
                Lang::Zh => format!(" · 已下载 {downloaded}"),
            });
        }
        if checking > 0 {
            summary.push_str(&match locale::lang() {
                Lang::En => format!(" · {checking} checking"),
                Lang::Zh => format!(" · {checking} 检测中"),
            });
        }
        if failed > 0 {
            summary.push_str(&match locale::lang() {
                Lang::En => format!(" · {failed} check failed"),
                Lang::Zh => format!(" · {failed} 检测失败"),
            });
        }

        // The model download path is the first thing on the page, above the
        // list: every download button below saves into this folder.
        let path_input = self.input(InputSlot::ModelPath, window, cx);
        let path_panel = components::section(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(BODY))
                                .text_color(theme::muted())
                                .child(locale::t("Model download path:", "模型下载路径:")),
                        )
                        .child(
                            div()
                                .id("model-path-drop")
                                .flex_1()
                                .min_w(px(0.0))
                                .on_drop(cx.listener(
                                    |this, paths: &ExternalPaths, _window, cx| {
                                        this.drop_chosen_path(
                                            FileDialogKind::PickModelFolder,
                                            paths,
                                            cx,
                                        );
                                    },
                                ))
                                .child(components::form_input(&path_input)),
                        )
                        .child(components::hint(
                            components::button(
                                "browse-model-folder",
                                locale::t("Browse", "浏览"),
                                true,
                                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                    this.start_file_dialog(FileDialogKind::PickModelFolder, cx);
                                    cx.notify();
                                }),
                            ),
                            locale::t(
                                "Choose the folder the STEP models are saved into",
                                "选择 STEP 模型保存的文件夹",
                            ),
                            HintArea::StatusBar,
                            cx,
                        ))
                        .child(components::hint(
                            components::button(
                                "open-model-folder",
                                locale::t("Open folder", "打开目录"),
                                true,
                                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                    let value = this.input_value(InputSlot::ModelPath, cx);
                                    this.open_path_box(&value, false, cx);
                                }),
                            ),
                            locale::t(
                                "Open the folder entered in the model download path box",
                                "在文件管理器中打开模型下载路径框中输入的目录",
                            ),
                            HintArea::StatusBar,
                            cx,
                        )),
                )
                .child(
                    div()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "Downloaded models are saved into this folder as <LCSC part number>.step; the download buttons below use this path.",
                            "下载的模型保存到该文件夹，文件名为 <立创编号>.step；下方列表的下载按钮都使用这个路径。",
                        )),
                ),
        );

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(components::panel_title(locale::t(
                        "LCSC 3D models",
                        "立创 3D 模型",
                    )))
                    .child(components::count_chip(total, theme::primary())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(summary),
                    )
                    .child(components::hint(
                        components::button(
                            "download-all-models",
                            locale::t("Download all", "全部下载"),
                            checking == 0 && available > 0,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.start_all_model_downloads(cx);
                            }),
                        ),
                        if checking > 0 {
                            locale::t(
                                "Wait for the checks to finish before downloading all",
                                "请等待检测完成后再全部下载",
                            )
                        } else if available == 0 {
                            locale::t("No part has a model to download", "没有可下载的 3D 模型")
                        } else {
                            locale::t(
                                "Download every available model — already saved models are skipped",
                                "下载所有可下载的模型，已保存的会跳过",
                            )
                        },
                        HintArea::StatusBar,
                        cx,
                    ))
                    .child(components::hint(
                        components::button(
                            "recheck-models",
                            locale::t("Check again", "重新检测"),
                            total > 0,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.recheck_models(cx);
                            }),
                        ),
                        locale::t(
                            "Look every collected part number up again",
                            "重新检测所有已收集料号的 3D 模型",
                        ),
                        HintArea::StatusBar,
                        cx,
                    )),
            );

        let description = div()
            .text_size(px(SMALL))
            .text_color(theme::muted())
            .child(locale::t(
                "Every collected LCSC part number is checked for a 3D model first. A part with a model gets Open, Download and Delete buttons on the right; a part without one cannot be downloaded. Download all saves every available model that is not saved yet.",
                "先检测每个已收集的立创料号是否有 3D 文件：有的在右侧提供打开、下载和删除按钮，没有的显示无法下载。全部下载会保存所有尚未保存的可下载模型。",
            ));

        let mut list = div()
            .id("model-download-list")
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0));

        if ids.is_empty() {
            list = list.child(components::empty_state(locale::t(
                "No collected LCSC part numbers yet — collect some on the Collect page first.",
                "还没有收集到立创料号 —— 请先在收集页添加。",
            )));
        } else {
            for (index, id) in ids.iter().enumerate() {
                let check = entries
                    .get(id.as_str())
                    .map(|entry| entry.check.clone())
                    .unwrap_or(ModelCheck::Checking);
                let download = entries
                    .get(id.as_str())
                    .map(|entry| entry.download.clone())
                    .unwrap_or(ModelDownload::Idle);

                let metadata = part_info.get(id.as_str());
                let mut title_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.0))
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::primary())
                            .child(id.clone()),
                    );
                if let Some(PartMetadataStatus::Ready(summary)) = metadata {
                    if !summary.name.trim().is_empty() {
                        title_row = title_row.child(
                            div()
                                .text_size(px(BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_color())
                                .child(summary.name.clone()),
                        );
                    }
                }
                let mut left = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .child(title_row);

                if let Some(PartMetadataStatus::Ready(summary)) = metadata {
                    let facts = summary.facts_line(locale::lang());
                    if !facts.is_empty() {
                        left = left.child(
                            div()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(facts),
                        );
                    }
                }

                if let ModelCheck::Available { title, .. } = &check {
                    if !title.is_empty() {
                        left = left.child(
                            div()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(title.clone()),
                        );
                    }
                }

                match &download {
                    ModelDownload::Done(path) => {
                        left = left.child(
                            div()
                                .id(format!("model-saved-{index}"))
                                .text_size(px(SMALL))
                                .text_color(theme::success())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!("{}: {path}", locale::t("Saved", "已保存"))),
                        );
                    }
                    ModelDownload::Failed(error) => {
                        left = left.child(components::hint(
                            div()
                                .id(format!("model-download-failed-{index}"))
                                .text_size(px(SMALL))
                                .text_color(theme::danger())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!(
                                    "{}: {error}",
                                    locale::t("Download failed", "下载失败")
                                )),
                            error.clone(),
                            HintArea::StatusBar,
                            cx,
                        ));
                    }
                    _ => {}
                }

                let right: AnyElement = match &check {
                    ModelCheck::Unknown | ModelCheck::Checking => div()
                        .flex_shrink_0()
                        .text_size(px(BODY))
                        .text_color(theme::muted())
                        .child(locale::t("Checking...", "检测中..."))
                        .into_any_element(),
                    ModelCheck::Unavailable => div()
                        .flex_shrink_0()
                        .text_size(px(BODY))
                        .text_color(theme::danger())
                        .child(locale::t("Cannot download", "无法下载"))
                        .into_any_element(),
                    ModelCheck::Failed(error) => {
                        let retry_id = id.clone();
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(components::hint(
                                div()
                                    .id(format!("model-check-failed-{index}"))
                                    .text_size(px(SMALL))
                                    .text_color(theme::danger())
                                    .child(locale::t("Check failed", "检测失败")),
                                error.clone(),
                                HintArea::StatusBar,
                                cx,
                            ))
                            .child(components::small_button(
                                format!("retry-model-check-{index}"),
                                locale::t("Retry", "重试"),
                                cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                                    this.retry_model_check(&retry_id, cx);
                                }),
                            ))
                            .into_any_element()
                    }
                    ModelCheck::Available { .. } => {
                        let busy =
                            matches!(download, ModelDownload::Queued | ModelDownload::Downloading);
                        let openable =
                            saved_model_path(id, &download, &download_directory).is_some();
                        let deletable = openable && !busy;
                        let label: &'static str = match &download {
                            ModelDownload::Queued => locale::t("Queued...", "排队中..."),
                            ModelDownload::Downloading => locale::t("Downloading...", "下载中..."),
                            ModelDownload::Done(_) => locale::t("Download again", "再次下载"),
                            ModelDownload::Failed(_) => locale::t("Retry download", "重试下载"),
                            ModelDownload::Idle => locale::t("Download", "下载"),
                        };
                        let clicked_id = id.clone();
                        let open_id = id.clone();
                        let delete_id = id.clone();
                        let mut right = div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0));
                        if matches!(download, ModelDownload::Done(_)) {
                            right = right.child(
                                div()
                                    .text_size(px(SMALL))
                                    .text_color(theme::success())
                                    .child(locale::t("Downloaded", "已下载")),
                            );
                        }
                        right = right.child(components::hint(
                            components::button(
                                format!("open-model-{index}"),
                                locale::t("Open", "打开"),
                                openable,
                                cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                                    this.open_downloaded_model(&open_id, cx);
                                }),
                            ),
                            if openable {
                                locale::t(
                                    "Open the saved model with its default application",
                                    "用默认程序打开已保存的模型文件",
                                )
                            } else {
                                locale::t(
                                    "Download the model before opening it",
                                    "下载模型后才能打开",
                                )
                            },
                            HintArea::StatusBar,
                            cx,
                        ));
                        right = right.child(components::button(
                            format!("download-model-{index}"),
                            label,
                            !busy,
                            cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                                this.start_model_download(&clicked_id, cx);
                            }),
                        ));
                        right
                            .child(components::hint(
                                components::button(
                                    format!("delete-model-{index}"),
                                    locale::t("Delete", "删除"),
                                    deletable,
                                    cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                                        this.delete_downloaded_model(&delete_id, cx);
                                    }),
                                )
                                .text_color(theme::danger()),
                                if busy {
                                    locale::t(
                                        "Wait for the download to finish before deleting",
                                        "下载完成前不能删除",
                                    )
                                } else if openable {
                                    locale::t(
                                        "Delete the saved STEP file",
                                        "删除已保存的 STEP 文件",
                                    )
                                } else {
                                    locale::t(
                                        "Download the model before deleting it",
                                        "下载模型后才能删除",
                                    )
                                },
                                HintArea::StatusBar,
                                cx,
                            ))
                            .into_any_element()
                    }
                };

                list = list.child(
                    div().mb(px(6.0)).child(components::row_frame(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .gap(px(12.0))
                            .child(left)
                            .child(right),
                    )),
                );
            }
        }

        let list_panel = components::section_fill(
            div()
                .flex()
                .flex_col()
                .w_full()
                .h_full()
                .min_h(px(0.0))
                .gap(px(10.0))
                .child(header)
                .child(description)
                .child(list),
        );

        div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .gap(px(10.0))
            .child(path_panel)
            .child(list_panel)
            .into_any_element()
    }

    /// Makes sure every collected part number has an entry, then puts each
    /// one still unchecked at the end of the single model request queue. The
    /// worker checks them one after another, half a second apart. Called while
    /// the Models page is drawn, so a part collected while the page is open is
    /// picked up on the next repaint.
    pub(crate) fn ensure_model_checks(&mut self) {
        let ids = match self.state.lock() {
            Ok(state) => state.get_unique_ids(),
            Err(_) => return,
        };
        let outcome = match self.model_download.lock() {
            Ok(mut state) => {
                state.sync(&ids);
                state.enqueue_pending_checks(&ids)
            }
            Err(_) => return,
        };
        if outcome.start_worker {
            model_download::spawn_model_worker(Arc::clone(&self.model_download));
        }
    }

    /// Drops the cached check results and looks every part up again.
    fn recheck_models(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut state) = self.model_download.lock() {
            state.reset_checks();
        }
        self.ensure_model_checks();
        cx.notify();
    }

    /// Retries one failed lookup.
    fn retry_model_check(&mut self, lcsc_id: &str, cx: &mut Context<Self>) {
        if let Ok(mut state) = self.model_download.lock() {
            if let Some(entry) = state.entries.get_mut(lcsc_id) {
                entry.check = ModelCheck::Unknown;
            }
        }
        self.ensure_model_checks();
        cx.notify();
    }

    /// Starts saving the part's STEP model into the model download folder.
    pub(crate) fn start_model_download(&mut self, lcsc_id: &str, cx: &mut Context<Self>) {
        let directory = self
            .state
            .lock()
            .map(|state| state.model_download_path.clone())
            .unwrap_or_default();
        let directory = directory.trim().trim_matches('"').trim().to_string();
        if directory.is_empty() {
            self.show_toast_error(locale::t(
                "Set the model download path first",
                "请先设置模型下载路径",
            ));
            cx.notify();
            return;
        }
        let outcome = match self.model_download.lock() {
            Ok(mut state) => state.enqueue_download(lcsc_id, Path::new(&directory)),
            Err(_) => model_download::QueueOutcome::default(),
        };
        if outcome.queued == 0 {
            return;
        }
        if outcome.start_worker {
            model_download::spawn_model_worker(Arc::clone(&self.model_download));
        }
        cx.notify();
    }

    /// Queues every available model that is not saved or queued yet. The one
    /// download worker fetches them in order, half a second apart.
    pub(crate) fn start_all_model_downloads(&mut self, cx: &mut Context<Self>) {
        let directory = self
            .state
            .lock()
            .map(|state| state.model_download_path.clone())
            .unwrap_or_default();
        let directory = directory.trim().trim_matches('"').trim().to_string();
        if directory.is_empty() {
            self.show_toast_error(locale::t(
                "Set the model download path first",
                "请先设置模型下载路径",
            ));
            cx.notify();
            return;
        }
        let ids = self
            .state
            .lock()
            .map(|state| state.get_unique_ids())
            .unwrap_or_default();
        let outcome = match self.model_download.lock() {
            Ok(mut state) => state.enqueue_all_downloads(&ids, Path::new(&directory)),
            Err(_) => model_download::QueueOutcome::default(),
        };
        if outcome.start_worker {
            model_download::spawn_model_worker(Arc::clone(&self.model_download));
        }
        if outcome.queued == 0 {
            self.show_toast_info(locale::t(
                "Nothing to download — available models are already saved or queued",
                "没有需要下载的模型 —— 可下载的模型都已保存或已在队列中",
            ));
        } else {
            let message = match locale::lang() {
                Lang::En => format!(
                    "Queued {} model(s) — downloading one by one, 0.5s apart",
                    outcome.queued
                ),
                Lang::Zh => format!(
                    "已加入下载队列：{} 个模型，按顺序逐个下载（间隔 0.5 秒）",
                    outcome.queued
                ),
            };
            self.show_toast_success(message);
        }
        cx.notify();
    }

    /// Opens the part's saved STEP model with the desktop's default application.
    pub(crate) fn open_downloaded_model(&mut self, lcsc_id: &str, cx: &mut Context<Self>) {
        let directory = self
            .state
            .lock()
            .map(|state| state.model_download_path.clone())
            .unwrap_or_default();
        let download = self
            .model_download
            .lock()
            .ok()
            .and_then(|state| {
                state
                    .entries
                    .get(lcsc_id)
                    .map(|entry| entry.download.clone())
            })
            .unwrap_or(ModelDownload::Idle);
        let Some(path) = saved_model_path(lcsc_id, &download, &directory) else {
            self.show_toast_error(locale::t(
                "Download the model before opening it",
                "请先下载模型再打开",
            ));
            cx.notify();
            return;
        };
        if let Err(error) = open_model_file(&path) {
            let message = match locale::lang() {
                Lang::En => format!("Could not open {path}: {error}"),
                Lang::Zh => format!("无法打开 {path}：{error}"),
            };
            self.show_toast_error(message);
        }
        cx.notify();
    }

    /// Deletes the part's saved STEP model file and marks it as not downloaded
    /// again. The collected LCSC part number itself stays in the list.
    pub(crate) fn delete_downloaded_model(&mut self, lcsc_id: &str, cx: &mut Context<Self>) {
        let directory = self
            .state
            .lock()
            .map(|state| state.model_download_path.clone())
            .unwrap_or_default();
        let download = self
            .model_download
            .lock()
            .ok()
            .and_then(|state| {
                state
                    .entries
                    .get(lcsc_id)
                    .map(|entry| entry.download.clone())
            })
            .unwrap_or(ModelDownload::Idle);
        let Some(path) = saved_model_path(lcsc_id, &download, &directory) else {
            self.show_toast_error(locale::t(
                "No saved model to delete",
                "没有可删除的已保存模型",
            ));
            cx.notify();
            return;
        };
        if let Err(error) = std::fs::remove_file(&path) {
            let message = match locale::lang() {
                Lang::En => format!("Could not delete {path}: {error}"),
                Lang::Zh => format!("无法删除 {path}：{error}"),
            };
            self.show_toast_error(message);
            cx.notify();
            return;
        }
        if let Ok(mut state) = self.model_download.lock() {
            state.clear_download(lcsc_id);
        }
        let message = match locale::lang() {
            Lang::En => format!("Deleted {path}"),
            Lang::Zh => format!("已删除 {path}"),
        };
        self.show_toast_success(message);
        cx.notify();
    }
}

/// The file for a part that is on disk right now: the path a finished download
/// recorded, or the file named after the part in the current download folder.
fn saved_model_path(lcsc_id: &str, download: &ModelDownload, directory: &str) -> Option<String> {
    if let ModelDownload::Done(path) = download {
        if Path::new(path).is_file() {
            return Some(path.clone());
        }
    }
    let directory = directory.trim().trim_matches('"').trim();
    if directory.is_empty() {
        return None;
    }
    let candidate = Path::new(directory).join(model_download::model_file_name(lcsc_id));
    candidate
        .is_file()
        .then(|| normalize_path_string(&candidate.to_string_lossy()))
}

/// Opens a saved model file with the desktop's associated application.
fn open_model_file(path: &str) -> Result<(), String> {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() || !Path::new(trimmed).is_file() {
        return Err(trimmed.to_string());
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        // ShellExecuteW wants the native backslash form for a full path.
        let native = trimmed.replace('/', "\\");
        let wide = |text: &str| -> Vec<u16> {
            std::ffi::OsStr::new(text)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let operation = wide("open");
        let file = wide(&native);
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err(trimmed.to_string());
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = trimmed;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{open_model_file, saved_model_path};
    use crate::model_download::ModelDownload;

    #[test]
    fn opening_a_missing_model_file_reports_it() {
        let missing = "Z:/seex-does-not-exist/missing.step";
        assert_eq!(open_model_file(missing), Err(missing.to_string()));
    }

    #[test]
    fn a_saved_model_is_found_by_its_done_path_or_the_download_folder() {
        let dir = std::env::temp_dir().join(format!("seex-open-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("C25804.step");
        std::fs::write(&file, b"ISO-10303-21;").unwrap();

        // After a finished download the recorded path wins.
        let recorded = file.to_string_lossy().replace('\\', "/");
        assert_eq!(
            saved_model_path(
                "C25804",
                &ModelDownload::Done(recorded.clone()),
                "Z:/elsewhere"
            ),
            Some(recorded)
        );
        // With no download state (or a deleted recorded file) the file named
        // after the part in the chosen folder is found.
        assert_eq!(
            saved_model_path("C25804", &ModelDownload::Idle, &dir.to_string_lossy()),
            Some(file.to_string_lossy().replace('\\', "/"))
        );
        assert_eq!(
            saved_model_path(
                "C25804",
                &ModelDownload::Done("Z:/gone/C25804.step".to_string()),
                &dir.to_string_lossy()
            ),
            Some(file.to_string_lossy().replace('\\', "/"))
        );
        assert_eq!(
            saved_model_path("C9999", &ModelDownload::Idle, &dir.to_string_lossy()),
            None
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
