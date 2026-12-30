//! The Collect page (`收集`): capture bar, clipboard history drawer, the
//! matched-components list as the hero, the always-visible BOM path/language
//! row and manual-import input in the footer, and the primary “next: export”
//! action.
//!
//! Everything the user needs for the common path is visible without a click:
//! nothing important is folded behind a toggle. Only the history drawer — a
//! view of past clipboard text — opens on request.

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::part_metadata::PartMetadataStatus;
use crate::ui::app::{
    FileDialogKind, HintArea, InputSlot, ManualImportStatus, Page, SeexUi, copy_to_clipboard,
    first_line,
};
use crate::ui::{components, fonts, locale, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;
const HISTORY_LIST_HEIGHT: f32 = 170.0;
const COMPACT_LABEL_WIDTH: f32 = 92.0;

fn compact_label(label: impl Into<SharedString>) -> Div {
    div()
        .w(px(COMPACT_LABEL_WIDTH))
        .flex_shrink_0()
        .flex()
        .items_center()
        .text_size(px(BODY))
        .text_color(theme::muted())
        .child(label.into())
}

impl SeexUi {
    pub(crate) fn monitor_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut page = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .gap(px(10.0))
            .child(self.capture_bar(cx));

        if self.show_history {
            page = page.child(self.history_panel(cx));
        }

        page = page
            .child(self.matched_panel(window, cx))
            .child(self.collect_footer(cx));
        page.into_any_element()
    }

    /// The state of the clipboard monitor, always visible at the top of the
    /// collect flow, with its pause button and the history toggle.
    fn capture_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (monitoring, history) = self
            .state
            .lock()
            .map(|state| (state.monitoring, state.history.len()))
            .unwrap_or((false, 0));
        let (label, color) = if monitoring {
            (locale::t("● Listening", "● 监听中"), theme::success())
        } else {
            (locale::t("● Paused", "● 已暂停"), theme::danger())
        };
        let status_text: Option<SharedString> = match &self.manual_import_status {
            Some(ManualImportStatus::Imported(count)) => Some(match locale::lang() {
                crate::ui::locale::Lang::En => format!("Imported {count} unique ID(s).").into(),
                crate::ui::locale::Lang::Zh => format!("已导入 {count} 个唯一 ID。").into(),
            }),
            Some(ManualImportStatus::NoIds) => {
                Some(locale::t("No LCSC component IDs found.", "未找到立创元件 ID。").into())
            }
            None => None,
        };

        components::section(
            div()
                .flex()
                .flex_row()
                .items_center()
                .w_full()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(14.0))
                        .bg(theme::chip_bg(color))
                        .border(px(theme::BORDER_SM))
                        .border_color(theme::border())
                        .font(fonts::display_font())
                        .text_size(px(BODY))
                        .text_color(theme::text_color())
                        .child(label),
                )
                .child(components::button(
                    "toggle-monitoring",
                    if monitoring {
                        locale::t("Pause", "暂停监听")
                    } else {
                        locale::t("Resume", "继续监听")
                    },
                    true,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            let enabled = !state.monitoring;
                            state.set_monitoring(enabled);
                        }
                        cx.notify();
                    }),
                ))
                .child(match status_text {
                    Some(text) => div()
                        .flex_1()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(text)
                        .into_any_element(),
                    None => div().flex_1().into_any_element(),
                })
                .child(components::hint(
                    components::button(
                        "toggle-history",
                        match locale::lang() {
                            crate::ui::locale::Lang::En => {
                                format!(
                                    "History ({history}) {}",
                                    if self.show_history { "▴" } else { "▾" }
                                )
                            }
                            crate::ui::locale::Lang::Zh => {
                                format!(
                                    "历史 ({history}) {}",
                                    if self.show_history { "▴" } else { "▾" }
                                )
                            }
                        },
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.show_history = !this.show_history;
                            cx.notify();
                        }),
                    ),
                    locale::t(
                        "Show what the clipboard monitor has seen",
                        "查看剪贴板监听到的内容",
                    ),
                    HintArea::StatusBar,
                    cx,
                )),
        )
        .into_any_element()
    }

    /// What the clipboard monitor has seen, newest first — a drawer on the
    /// Collect page instead of a separate tab.
    fn history_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let history = self
            .state
            .lock()
            .map(|state| state.history.clone())
            .unwrap_or_default();

        let header = components::section_header_inline(
            locale::t("Clipboard history", "剪贴板历史"),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(components::count_chip(history.len(), theme::primary()))
                .child(components::button(
                    "clear-history",
                    locale::t("Delete all", "全部删除"),
                    !history.is_empty(),
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            state.clear_history();
                        }
                        this.show_toast_info(locale::t("History cleared", "历史已清空"));
                        cx.notify();
                    }),
                )),
        );

        let mut list = div()
            .id("history-list")
            .flex()
            .flex_col()
            .w_full()
            .h(px(HISTORY_LIST_HEIGHT))
            .p(px(8.0))
            .rounded(px(theme::RADIUS_MD))
            .border(px(theme::BORDER_SM))
            .border_color(theme::subtle_border())
            .bg(theme::row_bg())
            .overflow_y_scrollbar()
            .pr(px(16.0));

        if history.is_empty() {
            list = list.child(components::empty_state(locale::t(
                "No history yet",
                "暂无历史记录",
            )));
        } else {
            for (index, (time, content)) in history.iter().enumerate() {
                let preview = first_line(content, 110);
                let mono = self.mono_family.clone();
                list = list.child(
                    div().mb(px(6.0)).child(components::row_frame(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .w_full()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(mono)
                                    .text_size(px(BODY))
                                    .text_color(theme::muted())
                                    .child(time.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(BODY))
                                    .text_color(theme::text_color())
                                    .child(preview),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(components::small_button(
                                        format!("copy-history-{index}"),
                                        locale::t("Copy", "复制"),
                                        {
                                            let copied = content.clone();
                                            cx.listener(
                                                move |this, _event: &ClickEvent, _window, cx| {
                                                    copy_to_clipboard(&copied);
                                                    this.show_toast_success(locale::t(
                                                        "Copied",
                                                        "已复制",
                                                    ));
                                                    cx.notify();
                                                },
                                            )
                                        },
                                    ))
                                    .child(components::small_button(
                                        format!("delete-history-{index}"),
                                        locale::t("Delete", "删除"),
                                        cx.listener(
                                            move |this, _event: &ClickEvent, _window, cx| {
                                                if let Ok(mut state) = this.state.lock() {
                                                    state.delete_history(index);
                                                }
                                                cx.notify();
                                            },
                                        ),
                                    )),
                            ),
                    )),
                );
            }
        }

        components::section(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(10.0))
                .child(header)
                .child(list),
        )
        .into_any_element()
    }

    /// The matched list, filling the remaining height, with its toolbar above
    /// and the BOM path/language row always visible underneath.
    fn matched_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Keep the brief part info (name, category, package, parameters) in
        // step with the matched list; it is fetched in the background.
        self.ensure_part_metadata();
        let part_info = self
            .part_metadata
            .lock()
            .map(|state| state.entries.clone())
            .unwrap_or_default();
        let (items, bom_running, bom_result, bom_language) = self
            .state
            .lock()
            .map(|state| {
                (
                    state.matched.clone(),
                    state.bom_running,
                    state.bom_last_result.clone(),
                    state.bom_language.clone(),
                )
            })
            .unwrap_or_default();
        let count = items.len();
        let export_label = if bom_running {
            locale::t("Exporting...", "导出中...")
        } else {
            locale::t("Export BOM CSV", "导出 BOM CSV")
        };

        let clear = if self.clear_confirm {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(BODY))
                        .text_color(theme::danger())
                        .child(locale::t("Sure?", "确定吗?")),
                )
                .child(components::button(
                    "clear-yes",
                    locale::t("Yes", "是"),
                    true,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            state.clear_all();
                        }
                        this.clear_confirm = false;
                        this.show_toast_info(locale::t("Cleared all data", "已清空所有数据"));
                        cx.notify();
                    }),
                ))
                .child(components::button(
                    "clear-no",
                    locale::t("No", "否"),
                    true,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.clear_confirm = false;
                        cx.notify();
                    }),
                ))
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(components::button(
                    "clear-all",
                    locale::t("Clear All", "清空全部"),
                    true,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.clear_confirm = true;
                        cx.notify();
                    }),
                ))
        };

        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .child(components::button(
                "copy-ids",
                locale::t("Copy IDs", "复制 ID"),
                true,
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.copy_ids(cx);
                }),
            ))
            .child(components::button(
                "export-bom",
                export_label,
                count > 0 && !bom_running,
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    crate::bom::spawn_save_matched(
                        std::sync::Arc::clone(&this.state),
                        crate::text_export::Format::Csv,
                    );
                    cx.notify();
                }),
            ))
            .child(components::button(
                "export-bom-markdown",
                locale::t("Export BOM Markdown", "导出 BOM Markdown"),
                count > 0 && !bom_running,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    crate::bom::spawn_save_matched(
                        std::sync::Arc::clone(&this.state),
                        crate::text_export::Format::Markdown,
                    );
                    cx.notify();
                }),
            ))
            .child(clear);

        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .gap(px(10.0))
            .child(
                div()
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
                                "Matched components",
                                "已匹配元件",
                            )))
                            .child(components::count_chip(count, theme::primary())),
                    )
                    .child(toolbar),
            );

        if let Some(result) = bom_result {
            let color = if bom_running {
                theme::muted()
            } else {
                theme::success()
            };
            body = body.child(div().text_size(px(BODY)).text_color(color).child(result));
        }

        let mut list = div()
            .id("matched-list")
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0));
        if items.is_empty() {
            list = list.child(components::empty_state(locale::t(
                "No matches yet — copy an LCSC part number and it appears here.",
                "暂无匹配结果 —— 复制立创商城编号后会自动出现在这里。",
            )));
        } else {
            for (index, item) in items.iter().enumerate() {
                let metadata = part_info.get(&item.lcsc_id);
                let summary = match metadata {
                    Some(PartMetadataStatus::Ready(summary)) => Some(summary),
                    _ => None,
                };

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
                            .child(item.lcsc_id.clone()),
                    );
                if let Some(summary) = summary {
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

                match metadata {
                    Some(PartMetadataStatus::Ready(summary)) => {
                        let facts = summary.facts_line(locale::lang());
                        if !facts.is_empty() {
                            left = left.child(components::hint(
                                div()
                                    .id(format!("matched-facts-{index}"))
                                    .text_size(px(SMALL))
                                    .text_color(theme::muted())
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(facts.clone()),
                                facts,
                                HintArea::StatusBar,
                                cx,
                            ));
                        }
                    }
                    Some(PartMetadataStatus::Failed(_)) => {
                        left = left.child(
                            div()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Details unavailable", "暂未获取到名称与参数")),
                        );
                    }
                    _ => {
                        left = left.child(
                            div()
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t("Loading details...", "正在获取名称与参数...")),
                        );
                    }
                }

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
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(components::small_button(
                                        format!("copy-matched-{index}"),
                                        locale::t("Copy", "复制"),
                                        {
                                            let id = item.lcsc_id.clone();
                                            cx.listener(
                                                move |this, _event: &ClickEvent, _window, cx| {
                                                    copy_to_clipboard(&id);
                                                    this.show_toast_success(locale::t(
                                                        "Copied",
                                                        "已复制",
                                                    ));
                                                    cx.notify();
                                                },
                                            )
                                        },
                                    ))
                                    .child(components::small_button(
                                        format!("delete-matched-{index}"),
                                        locale::t("Delete", "删除"),
                                        cx.listener(
                                            move |this, _event: &ClickEvent, _window, cx| {
                                                if let Ok(mut state) = this.state.lock() {
                                                    state.delete_matched(index);
                                                }
                                                cx.notify();
                                            },
                                        ),
                                    )),
                            ),
                    )),
                );
            }
        }
        body = body.child(list);

        // BOM settings are always visible in one compact row: save path,
        // browse and metadata language. No toggle needed.
        let path_input = self.input(InputSlot::MatchedPath, window, cx);
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .w_full()
                .gap(px(10.0))
                .child(compact_label(locale::t("BOM path:", "BOM 路径:")))
                .child(
                    div()
                        .id("bom-path-drop")
                        .flex_1()
                        .min_w(px(0.0))
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                            this.drop_chosen_path(FileDialogKind::SaveCsv, paths, cx);
                        }))
                        .child(components::form_input(&path_input)),
                )
                .child(components::hint(
                    components::button(
                        "browse-save-csv",
                        locale::t("Browse", "浏览"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_file_dialog(FileDialogKind::SaveCsv, cx);
                            cx.notify();
                        }),
                    ),
                    locale::t(
                        "Choose where the BOM file is saved",
                        "选择 BOM 文件的保存位置",
                    ),
                    HintArea::StatusBar,
                    cx,
                ))
                .child(components::hint(
                    components::button(
                        "open-bom-folder",
                        locale::t("Open folder", "打开目录"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            let value = this.input_value(InputSlot::MatchedPath, cx);
                            this.open_path_box(&value, true, cx);
                        }),
                    ),
                    locale::t(
                        "Open the folder containing the BOM path entered in the box",
                        "在文件管理器中打开 BOM 路径框中输入的文件所在目录",
                    ),
                    HintArea::StatusBar,
                    cx,
                ))
                .child(compact_label(locale::t("Metadata:", "元数据:")))
                .child(components::selectable(
                    "bom-chinese",
                    locale::t("Chinese", "中文"),
                    bom_language != "english",
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            state.set_bom_language("chinese".to_string());
                        }
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                ))
                .child(components::selectable(
                    "bom-english",
                    locale::t("English", "英文"),
                    bom_language == "english",
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            state.set_bom_language("english".to_string());
                        }
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                )),
        );

        components::section_fill(body).into_any_element()
    }

    /// The bottom line: the always-visible manual-import box (Enter imports)
    /// and the primary “next: export” action.
    fn collect_footer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self
            .state
            .lock()
            .map(|state| state.matched.len())
            .unwrap_or(0);
        let import_input = &self.import_input;
        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .flex_shrink_0()
            .gap(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(components::form_input(import_input)),
            )
            .child(components::hint(
                components::button(
                    "import-ids",
                    locale::t("Import IDs", "导入 ID"),
                    true,
                    cx.listener(|this, _event: &ClickEvent, window, cx| {
                        this.import_ids(window, cx);
                        cx.notify();
                    }),
                ),
                locale::t(
                    "Add the LCSC ids typed or pasted in the box (Enter also imports)",
                    "导入输入框中的立创编号（按回车也可以）",
                ),
                HintArea::StatusBar,
                cx,
            ))
            .child(components::hint(
                components::primary_button(
                    "next-export",
                    match locale::lang() {
                        crate::ui::locale::Lang::En => {
                            format!("Next: export EDA libraries ({count}) →")
                        }
                        crate::ui::locale::Lang::Zh => {
                            format!("下一步：导出 EDA 库 ({count}) →")
                        }
                    },
                    count > 0,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.page = Page::Export;
                        cx.notify();
                    }),
                ),
                if count > 0 {
                    locale::t(
                        "Go to the export page with this list",
                        "带着当前匹配列表前往导出页",
                    )
                } else {
                    locale::t(
                        "Collect at least one LCSC part number first",
                        "请先收集至少一个立创编号",
                    )
                },
                HintArea::StatusBar,
                cx,
            ))
            .into_any_element()
    }

    pub(crate) fn import_ids(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.import_input.read(cx).value().to_string();
        let count = self
            .state
            .lock()
            .map(|mut state| {
                let imported = crate::extract::extract_lcsc_ids(&text);
                let count = imported.len();
                state.import_text(text);
                count
            })
            .unwrap_or(0);
        self.manual_import_status = Some(if count == 0 {
            ManualImportStatus::NoIds
        } else {
            ManualImportStatus::Imported(count)
        });
        if count == 0 {
            self.show_toast_info(locale::t(
                "No LCSC component IDs found.",
                "未找到立创元件 ID。",
            ));
        } else {
            let message = match locale::lang() {
                crate::ui::locale::Lang::En => format!("Imported {count} ID(s)."),
                crate::ui::locale::Lang::Zh => format!("已导入 {count} 个 ID。"),
            };
            self.show_toast_success(message);
        }
        self.import_input
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    fn copy_ids(&mut self, cx: &mut Context<Self>) {
        let ids = self
            .state
            .lock()
            .map(|state| state.get_unique_ids())
            .unwrap_or_default();
        if ids.is_empty() {
            self.show_toast_info(locale::t("No IDs to copy", "没有可复制的 ID"));
        } else {
            copy_to_clipboard(&ids.join("\n"));
            let count = ids.len();
            let message = match locale::lang() {
                crate::ui::locale::Lang::En => format!("Copied {count} IDs"),
                crate::ui::locale::Lang::Zh => format!("已复制 {count} 个 ID"),
            };
            self.show_toast_success(message);
        }
        cx.notify();
    }
}
