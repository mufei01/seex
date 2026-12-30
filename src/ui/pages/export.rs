//! The Export page: the export run at the top, the settings that feed it
//! underneath.
//!
//! Ported from `SeexApp::export_page` in `src/main.rs`. The two panels, the
//! 180px label column, the scope buttons, and the toggle row are the same; the
//! failed-ID list, which used to pop up over the page, is now shown inside the
//! export panel where it cannot cover anything.

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::altium::version::AdLibVersion;
use crate::ui::app::{ColorSlot, FileDialogKind, HintArea, InputSlot, PathField, SeexUi};
use crate::ui::files::open_folder;
use crate::ui::locale::Lang;
use crate::ui::{components, locale, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;

/// The five numbers `render_export_metrics` scraped out of an export result.
fn metric_values(result: &str) -> Vec<(&'static str, String)> {
    let mut metrics: Vec<(&'static str, String)> = Vec::new();
    for line in result.lines().filter(|line| !line.trim().is_empty()) {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("Elapsed:") {
            metrics.push(("Elapsed", value.trim().to_string()));
        } else if trimmed.contains("Total:") {
            for key in ["Total", "Success", "Skipped", "Failed"] {
                if let Some((_, value)) = trimmed.split_once(&format!("{key}:")) {
                    metrics.push((
                        key,
                        value.split('|').next().unwrap_or(value).trim().to_string(),
                    ));
                }
            }
        }
    }
    metrics
}

fn metric_labels() -> [&'static str; 5] {
    match locale::lang() {
        Lang::En => ["Elapsed", "Total", "Success", "Skipped", "Failed"],
        Lang::Zh => ["耗时", "总数", "成功", "跳过", "失败"],
    }
}

fn failed_ids(result: &str) -> Vec<String> {
    result
        .lines()
        .find(|line| line.trim().to_ascii_lowercase().starts_with("failed ids:"))
        .map(|line| crate::extract::extract_lcsc_ids(line))
        .unwrap_or_default()
}

/// The reason a run failed, for the page to show.
///
/// A failed run reports no counts, so without this a failure that never got as far as
/// exporting anything looked like a run that did nothing at all.
fn failure_reason(result: &str) -> Option<String> {
    let mut lines = result.lines().map(str::trim).filter(|l| !l.is_empty());
    let status = lines.clone().find(|line| line.starts_with("Status:"))?;
    if !status.to_ascii_lowercase().contains("failed") {
        return None;
    }
    lines
        .find(|line| {
            ![
                "Status:",
                "Target:",
                "Elapsed:",
                "Failed IDs:",
                "Failed ids:",
                "Targets:",
                "Output directory:",
                "Library name:",
                "Parallel:",
                "Continue on error:",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        })
        .map(ToOwned::to_owned)
}

/// The parts whose exported 3D model still carries the EasyEDA logo.
fn models_with_logo(result: &str) -> Option<String> {
    result
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix(crate::step_model::LOGO_KEPT_PREFIX)
        })
        .map(|parts| parts.trim().to_string())
        .filter(|parts| !parts.is_empty())
}

/// The symbol location as the Cadence back end takes it. An `.olb` is used as
/// given. A folder stands for the default library in it, which makes the back
/// end look for the numbered category libraries (`01_Resistors.olb` ...) there.
pub(crate) fn symbol_library(value: &str) -> String {
    let value = value.trim().trim_matches('"').trim();
    if value.is_empty() || value.to_ascii_lowercase().ends_with(".olb") {
        value.to_string()
    } else {
        crate::cadence::olb_in_folder(value)
    }
}

/// Whether every Cadence output location is set.
fn cadence_locations_set(state: &crate::monitor::MonitorState) -> bool {
    [
        &state.export_cadence_olb,
        &state.export_cadence_footprint_dir,
        &state.export_cadence_padstack_dir,
        &state.export_cadence_model_dir,
    ]
    .iter()
    .all(|value| !value.trim().is_empty())
}

/// Whether a Cadence export can start: the Cadence folder is bound and the four
/// output locations are set.
fn cadence_ready(state: &crate::monitor::MonitorState) -> bool {
    !state.export_cadence_root.trim().is_empty() && cadence_locations_set(state)
}

impl SeexUi {
    pub(crate) fn export_page(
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
            .child(self.export_run_panel(cx));
        // Only show the failures panel when there is something in it.
        if !self.last_failed_ids().is_empty() {
            page = page.child(self.failed_ids_panel(cx));
        }
        page.child(self.export_settings_panel(window, cx))
            .into_any_element()
    }

    /// The failed components of the last run, given the bottom of the page.
    ///
    /// They used to be one comma-joined line inside the run panel, which cut
    /// them off as soon as there were a few; here each id is a chip of its own
    /// and the list scrolls rather than clipping.
    fn failed_ids_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ids = self.last_failed_ids();
        let count = ids.len();
        let accent = theme::danger();

        let mut body = div().flex().flex_col().gap(px(8.0)).w_full().child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(components::panel_title(locale::t("Failed IDs", "失败 ID")))
                .child(components::count_chip(count, accent))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "Components the last export could not write.",
                            "上次导出未能写入的元件。",
                        )),
                )
                .child(components::button(
                    "copy-failed-ids",
                    locale::t("Copy IDs", "复制 ID"),
                    count > 0,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.copy_failed_ids(cx);
                    }),
                )),
        );
        let mut chips = div().flex().flex_row().flex_wrap().gap(px(8.0)).w_full();
        for id in &ids {
            chips = chips.child(components::chip(id.clone(), theme::danger()));
        }
        body = body.child(
            div()
                .id("failed-ids-scroll")
                .w_full()
                .max_h(px(72.0))
                .overflow_y_scrollbar()
                .pr(px(16.0))
                .child(chips),
        );

        components::section(body).into_any_element()
    }

    /// The ids the last export failed on.
    fn last_failed_ids(&self) -> Vec<String> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.export_last_result.clone())
            .map(|result| failed_ids(&result))
            .unwrap_or_default()
    }

    /// Copies the failed ids, the way the Monitor page copies the matched ones.
    fn copy_failed_ids(&mut self, cx: &mut Context<Self>) {
        let ids = self.last_failed_ids();
        if ids.is_empty() {
            self.show_toast_info(locale::t("No failed IDs to copy", "没有可复制的失败 ID"));
        } else {
            crate::ui::app::copy_to_clipboard(&ids.join("\n"));
            let count = ids.len();
            let message = match locale::lang() {
                Lang::En => format!("Copied {count} failed IDs"),
                Lang::Zh => format!("已复制 {count} 个失败 ID"),
            };
            self.show_toast_success(message);
        }
        cx.notify();
    }

    fn export_run_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (matched_count, running, result, progress, output_path) = self
            .state
            .lock()
            .map(|state| {
                (
                    state.matched.len(),
                    state.export_running,
                    state.export_last_result.clone(),
                    state.export_progress.as_ref().map(|progress| {
                        (progress.current, progress.total, progress.message.clone())
                    }),
                    state.export_output_path.clone(),
                )
            })
            .unwrap_or_default();
        // A Cadence export needs a bound Cadence folder and its four locations.
        let unbound = self
            .state
            .lock()
            .map(|state| state.export_target == "cadence" && !cadence_ready(&state))
            .unwrap_or(false);

        // One compact row: title + Ready chip on the left, the primary Export
        // button on the right. The output path lives in the settings row below,
        // so it does not need to be repeated here.
        let mut body = div().flex().flex_col().w_full().gap(px(8.0)).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .w_full()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(10.0))
                        .child(components::panel_title(locale::t(
                            "Export EDA libraries",
                            "导出 EDA 库",
                        )))
                        .child(components::metric_pill(
                            locale::t("Ready", "待导出"),
                            matched_count,
                            theme::primary(),
                        )),
                )
                .child(components::hint(
                    components::primary_button(
                        "export-library",
                        if running {
                            locale::t("Running...", "运行中...")
                        } else {
                            locale::t("Export Library", "导出库")
                        },
                        matched_count > 0 && !running && !unbound,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_export();
                            cx.notify();
                        }),
                    ),
                    if matched_count == 0 {
                        locale::t(
                            "Collect at least one LCSC part number first",
                            "请先收集至少一个立创编号",
                        )
                    } else if unbound {
                        locale::t("Bind the Cadence folder first", "请先绑定 Cadence 目录")
                    } else {
                        locale::t(
                            "Export the matched parts with these settings",
                            "按当前设置导出已匹配的元件",
                        )
                    },
                    HintArea::StatusBar,
                    cx,
                )),
        );

        // The progress bar stays visible for the whole export run, not only
        // between updates, so the user can always see that seex is working.
        let bar = if let Some((current, total, message)) = progress {
            let value = if total > 0 {
                current as f32 / total as f32
            } else {
                0.0
            };
            Some(components::progress_bar(value, message).into_any_element())
        } else if running {
            Some(
                components::progress_bar(0.08, locale::t("Exporting...", "正在导出..."))
                    .into_any_element(),
            )
        } else {
            None
        };
        if let Some(bar) = bar {
            body = body.child(div().flex().flex_row().items_center().w_full().child(bar));
        }

        if let Some(result) = &result {
            let metrics = metric_values(result);
            let mut metric_row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(10.0))
                .w_full();
            for (index, label) in metric_labels().iter().enumerate() {
                let key = ["Elapsed", "Total", "Success", "Skipped", "Failed"][index];
                let value = metrics
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_else(|| "0".to_string());
                let color = if key == "Elapsed" || key == "Success" {
                    theme::success()
                } else if key == "Failed" && value != "0" {
                    theme::danger()
                } else {
                    theme::text_color()
                };
                metric_row =
                    metric_row.child(components::pill_text(format!("{label} {value}"), color));
            }
            if !output_path.trim().is_empty() {
                let path = output_path.clone();
                let error_prefix: SharedString =
                    locale::t("Folder not found: ", "目录不存在：").into();
                metric_row = metric_row.child(components::hint(
                    components::button(
                        "open-export-folder",
                        locale::t("Open folder ↗", "打开输出目录 ↗"),
                        true,
                        cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                            if let Err(err) = open_folder(&path) {
                                this.show_toast_error(format!("{error_prefix}{err}"));
                                cx.notify();
                            }
                        }),
                    ),
                    locale::t(
                        "Open the output folder in the file manager",
                        "在文件管理器中打开输出目录",
                    ),
                    HintArea::StatusBar,
                    cx,
                ));
            }
            body = body.child(metric_row);
            if !output_path.trim().is_empty() {
                body = body.child(
                    div()
                        .w_full()
                        .font(crate::ui::fonts::display_font())
                        .text_size(px(BODY))
                        .text_color(theme::primary())
                        .child(locale::t(
                            "Export finished — click “Open folder ↗” to see the exported files.",
                            "导出结束 —— 点击“打开输出目录 ↗”查看导出的文件。",
                        )),
                );
            }
        }

        if let Some(reason) = result.as_deref().and_then(failure_reason) {
            body = body.child(
                div()
                    .w_full()
                    .text_size(px(BODY))
                    .text_color(theme::danger())
                    .child(reason),
            );
        }
        if let Some(parts) = result.as_deref().and_then(models_with_logo) {
            let message = match locale::lang() {
                Lang::En => format!(
                    "The EasyEDA logo could not be removed from these 3D models; the original models were exported: {parts}"
                ),
                Lang::Zh => {
                    format!("以下元件的 3D 模型无法去除 EasyEDA 标志，已导出原始模型：{parts}")
                }
            };
            body = body.child(
                div()
                    .w_full()
                    .text_size(px(BODY))
                    .text_color(theme::danger())
                    .child(message),
            );
        }

        components::section(body).into_any_element()
    }

    /// Builds the request the egui page built inline and hands it to the same
    /// exporter task.
    fn start_export(&mut self) {
        let request = {
            let Ok(state) = self.state.lock() else {
                return;
            };
            let ids = state.get_unique_ids();
            // Custom parameters now belong to BOM export mode, where each
            // imported row carries its own five values. The ordinary export
            // always uses the fetched parameters and has no one-part limit.
            let custom_sch_params = crate::custom_params::CustomSchParams::default();
            crate::exporter::ExportRequest {
                ids,
                target: state.export_target.clone(),
                output_path: state.export_output_path.clone(),
                mode: match state.export_target.as_str() {
                    "kicad" => state.export_kicad_mode.clone(),
                    "cadence" => state.export_cadence_mode.clone(),
                    _ => state.export_mode.clone(),
                },
                merge: state.export_merge,
                append: state.export_append,
                library_name: state.export_library_name.clone(),
                parallel: state.export_parallel,
                continue_on_error: state.export_continue_on_error,
                lcsc_english: state.export_lcsc_english,
                force: state.export_force,
                schematic_stroke_color: self.schematic_stroke_color,
                schematic_fill_color: self.schematic_fill_color,
                remove_model_logo: state.export_remove_model_logo,
                custom_sch_params,
                cadence_root: state.export_cadence_root.clone(),
                allegro_product: state.export_allegro_product.clone(),
                cadence_olb: symbol_library(&state.export_cadence_olb),
                cadence_footprint_dir: state.export_cadence_footprint_dir.clone(),
                cadence_padstack_dir: state.export_cadence_padstack_dir.clone(),
                cadence_model_dir: state.export_cadence_model_dir.clone(),
                // This page has one logo switch for every target.
                cadence_keep_model_logo: !state.export_remove_model_logo,
                cadence_new_library: state.export_cadence_new_library,
                ad_version: AdLibVersion::from_id(&state.export_ad_version),
            }
        };
        crate::exporter::spawn_export(std::sync::Arc::clone(&self.state), request);
    }

    /// The Cadence part of the settings: the four output locations in place of
    /// the export directory and library name, and the bound Cadence folder.
    fn cadence_rows(
        &mut self,
        mut body: Div,
        scope_row: Div,
        toggles_row: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let bound = self
            .state
            .lock()
            .map(|state| !state.export_cadence_root.trim().is_empty())
            .unwrap_or(false);
        let bind_error = self.cadence_bind_error.clone().map(|error| {
            div()
                .w_full()
                .text_size(px(SMALL))
                .text_color(theme::danger())
                .child(error)
        });

        if !bound {
            // Nothing else can work without Cadence, so this comes first.
            body = body
                .child(
                    div()
                        .id("cadence-bind-drop")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        // Dropping the Cadence folder here binds it, just like
                        // the button's folder picker.
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                            this.drop_chosen_path(FileDialogKind::PickCadenceRoot, paths, cx);
                        }))
                        .child(components::fixed_label(locale::t(
                            "Cadence folder:",
                            "Cadence 目录:",
                        )))
                        .child(components::selectable(
                            "cadence-bind",
                            locale::t("Choose Cadence folder", "选择 Cadence 目录"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.start_file_dialog(FileDialogKind::PickCadenceRoot, cx);
                                cx.notify();
                            }),
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "Bind your Cadence folder before the first export: pick the folder Cadence is installed in (the release such as SPB_26.1, or a folder above it). The release and the Allegro product are found once and remembered, so exports start right away.",
                            "首次导出前请先绑定 Cadence 目录：选择 Cadence 的安装目录（如 SPB_26.1，或其上级目录）。程序会找到其中的版本目录和 Allegro 产品并记住，之后导出无需再次查找。",
                        )),
                );
            if let Some(error) = bind_error {
                body = body.child(error);
            }
            return body;
        }

        let new_library = self
            .state
            .lock()
            .map(|state| state.export_cadence_new_library)
            .unwrap_or_default();
        for (field, id, label) in [
            (
                PathField::Symbols,
                "browse-symbols",
                locale::t("Symbol library:", "符号库:"),
            ),
            (
                PathField::Footprints,
                "browse-footprints",
                locale::t("Footprints:", "封装:"),
            ),
            (
                PathField::Padstacks,
                "browse-padstacks",
                locale::t("Padstacks:", "焊盘:"),
            ),
            (
                PathField::Models,
                "browse-models",
                locale::t("3D models:", "3D 模型:"),
            ),
        ] {
            let input = self.input(field.input_slot(), window, cx);
            // One Browse for the symbols: an existing library to merge into, or
            // the folder a new library is created in.
            let dialog = match field {
                PathField::Symbols if !new_library => FileDialogKind::PickOlb,
                _ => FileDialogKind::PickCadenceFolder(field),
            };
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(components::fixed_label(label))
                .child(
                    div()
                        .id(format!("{id}-drop"))
                        .flex_1()
                        // Drop a file/folder from the file manager onto the box.
                        .on_drop(
                            cx.listener(move |this, paths: &ExternalPaths, _window, cx| {
                                this.drop_chosen_path(dialog, paths, cx);
                            }),
                        )
                        .child(components::form_input(&input)),
                );
            row = row.child(components::button(
                id,
                locale::t("Browse", "浏览"),
                true,
                cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.start_file_dialog(dialog, cx);
                    cx.notify();
                }),
            ));
            let file_field = field == PathField::Symbols;
            row = row.child(components::hint(
                components::button(
                    format!("open-{id}-folder"),
                    locale::t("Open folder", "打开目录"),
                    true,
                    cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        let value = this.input_value(field.input_slot(), cx);
                        this.open_path_box(&value, file_field, cx);
                    }),
                ),
                locale::t(
                    "Open the folder entered in the path box in the file manager",
                    "在文件管理器中打开路径框中输入的目录",
                ),
                HintArea::StatusBar,
                cx,
            ));
            body = body.child(row);
            if field == PathField::Symbols {
                let mut modes = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .flex_1()
                    .gap(px(12.0));
                for (value, mode_id, mode_label) in [
                    (
                        false,
                        "cadence-olb-merge",
                        locale::t("Merge into existing library", "合并到现有库"),
                    ),
                    (
                        true,
                        "cadence-olb-new",
                        locale::t("Create a new library", "自动新建库"),
                    ),
                ] {
                    modes = modes.child(components::selectable(
                        mode_id,
                        mode_label,
                        new_library == value,
                        cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                state.export_cadence_new_library = value;
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ));
                }
                body = body
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .w_full()
                            .gap(px(12.0))
                            .child(components::label_gutter())
                            .child(modes),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .w_full()
                            .gap(px(12.0))
                            .child(components::label_gutter())
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(SMALL))
                                    .text_color(theme::muted())
                                    .child(if new_library {
                                        locale::t(
                                            "A new library is created in this folder (or at this .olb path); an existing file is never overwritten, a new one named <name>_<date>_<time>.olb is made next to it.",
                                            "在此文件夹（或此 .olb 路径）新建库；已有文件不会被覆盖，会在旁边新建 <名称>_<日期>_<时间>.olb。",
                                        )
                                    } else {
                                        locale::t(
                                            "Symbols are added to this library; parts already in it are kept. With numbered category libraries next to it (01_Resistors.olb, 07_ICs.olb ...), or when a folder is given, each part goes into the library of its kind.",
                                            "符号加入此库，库中已有的器件保留。若旁边有编号分类库（01_Resistors.olb、07_ICs.olb ……），或填写的是文件夹，每个器件加入对应类别的库。",
                                        )
                                    }),
                            ),
                    );
            }
        }

        let locations_set = self
            .state
            .lock()
            .map(|state| cadence_locations_set(&state))
            .unwrap_or(true);
        if !locations_set {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .gap(px(12.0))
                    .child(components::label_gutter())
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(SMALL))
                            .text_color(theme::danger())
                            .child(locale::t(
                                "Set all four locations to export.",
                                "四个位置都设置后才能导出。",
                            )),
                    ),
            );
        }

        let root_input = self.input(InputSlot::CadenceRoot, window, cx);
        let product_input = self.input(InputSlot::AllegroProduct, window, cx);
        let parallel_input = self.input(InputSlot::Parallel, window, cx);
        body = body
            .child(scope_row)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .child(components::fixed_label(locale::t(
                        "Cadence folder:",
                        "Cadence 目录:",
                    )))
                    .child(
                        div()
                            .id("cadence-root-drop")
                            .flex_1()
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                                this.drop_chosen_path(FileDialogKind::PickCadenceRoot, paths, cx);
                            }))
                            .child(components::form_input(&root_input)),
                    )
                    .child(components::button(
                        "cadence-rebind",
                        locale::t("Browse", "浏览"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_file_dialog(FileDialogKind::PickCadenceRoot, cx);
                            cx.notify();
                        }),
                    ))
                    .child(components::hint(
                        components::button(
                            "open-cadence-root-folder",
                            locale::t("Open folder", "打开目录"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                let value = this.input_value(InputSlot::CadenceRoot, cx);
                                this.open_path_box(&value, false, cx);
                            }),
                        ),
                        locale::t(
                            "Open the Cadence folder entered in the path box",
                            "在文件管理器中打开路径框中输入的 Cadence 目录",
                        ),
                        HintArea::StatusBar,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .child(components::fixed_label(locale::t(
                        "Allegro product:",
                        "Allegro 产品:",
                    )))
                    .child(
                        div()
                            .w(px(320.0))
                            .child(components::form_input(&product_input)),
                    )
                    .child(
                        div()
                            .text_size(px(BODY))
                            .text_color(theme::muted())
                            .child(locale::t("Parallel jobs:", "并行任务数:")),
                    )
                    .child(
                        div()
                            .w(px(80.0))
                            .child(components::form_input_compact(&parallel_input)),
                    ),
            );
        if let Some(error) = bind_error {
            body = body.child(error);
        }
        body.child(toggles_row)
    }

    fn export_settings_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (
            target,
            mode,
            merge,
            append,
            continue_on_error,
            force,
            english,
            remove_logo,
            ad_version,
        ) = self
            .state
            .lock()
            .map(|state| {
                (
                    state.export_target.clone(),
                    match state.export_target.as_str() {
                        "kicad" => state.export_kicad_mode.clone(),
                        "cadence" => state.export_cadence_mode.clone(),
                        _ => state.export_mode.clone(),
                    },
                    state.export_merge,
                    state.export_append,
                    state.export_continue_on_error,
                    state.export_force,
                    state.export_lcsc_english,
                    state.export_remove_model_logo,
                    AdLibVersion::from_id(&state.export_ad_version),
                )
            })
            .unwrap_or_default();

        let path_input = self.input(InputSlot::ExportPath, window, cx);
        let library_input = self.input(InputSlot::LibraryName, window, cx);
        let parallel_input = self.input(InputSlot::Parallel, window, cx);
        let stroke_input = self.input(InputSlot::StrokeHex, window, cx);
        let fill_input = self.input(InputSlot::FillHex, window, cx);
        // The pickers behind the two swatches. A colour typed into a hex box is
        // folded in here, where the `Window` the sliders need is available.
        let stroke_picker = self.color_picker(ColorSlot::Stroke, window, cx);
        let fill_picker = self.color_picker(ColorSlot::Fill, window, cx);
        self.sync_color_pickers(window, cx);
        stroke_picker.update(cx, |state, cx| state.sync_pending_value(window, cx));
        fill_picker.update(cx, |state, cx| state.sync_pending_value(window, cx));

        let target_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .child(components::fixed_label(locale::t(
                "EDA target:",
                "EDA 目标:",
            )))
            .child(components::selectable(
                "target-altium",
                "Altium",
                target != "kicad" && target != "cadence",
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    if let Ok(mut state) = this.state.lock() {
                        state.set_export_target("altium".to_string());
                    }
                    this.refresh_input(InputSlot::ExportPath);
                    this.close_color_pickers(cx);
                    this.mark_config_dirty();
                    cx.notify();
                }),
            ))
            .child(components::selectable(
                "target-kicad",
                "KiCad",
                target == "kicad",
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    if let Ok(mut state) = this.state.lock() {
                        state.set_export_target("kicad".to_string());
                    }
                    this.refresh_input(InputSlot::ExportPath);
                    this.close_color_pickers(cx);
                    this.mark_config_dirty();
                    cx.notify();
                }),
            ))
            .child(components::selectable(
                "target-cadence",
                "Cadence",
                target == "cadence",
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    if let Ok(mut state) = this.state.lock() {
                        state.set_export_target("cadence".to_string());
                    }
                    this.refresh_input(InputSlot::ExportPath);
                    this.close_color_pickers(cx);
                    this.mark_config_dirty();
                    cx.notify();
                }),
            ));

        let mut scope_row =
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(components::fixed_label(locale::t(
                    "Export scope:",
                    "导出范围:",
                )));

        let modes: [(&'static str, &'static str); 4] = match target.as_str() {
            "kicad" => [
                ("full", locale::t("Full", "完整")),
                ("symbol", locale::t("Symbol", "符号")),
                ("footprint", locale::t("Footprint", "封装")),
                ("3d", "3D"),
            ],
            "cadence" => [
                ("full", locale::t("Full", "完整")),
                ("symbol", "Capture"),
                ("footprint", "Allegro"),
                ("3d", "3D"),
            ],
            _ => [
                ("full", locale::t("Full", "完整")),
                ("schlib", "SchLib"),
                ("pcblib", "PcbLib"),
                ("3d", "3D"),
            ],
        };
        for (value, label) in modes {
            let target = target.clone();
            scope_row = scope_row.child(components::selectable(
                format!("scope-{value}"),
                label,
                mode == value,
                cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    if let Ok(mut state) = this.state.lock() {
                        match target.as_str() {
                            "kicad" => state.set_export_kicad_mode(value.to_string()),
                            "cadence" => state.set_export_cadence_mode(value.to_string()),
                            _ => state.set_export_mode(value.to_string()),
                        }
                    }
                    this.mark_config_dirty();
                    cx.notify();
                }),
            ));
        }

        let mut toggles = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .flex_1()
            .gap(px(12.0));

        // Merge belongs to Altium alone: a KiCad or Cadence export always writes
        // one named library, so there is nothing to merge. Append applies to
        // all three, with the same meaning in each. Altium's 3D scope only
        // downloads models, so neither applies there.
        let altium = target != "kicad" && target != "cadence";
        if !(altium && mode == "3d") {
            if altium {
                toggles = toggles.child(components::hint(
                    components::selectable(
                        "toggle-merge",
                        locale::t("Merge", "合并"),
                        merge,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                let next = !state.export_merge;
                                state.set_export_merge(next);
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ),
                    locale::t(
                        "Merge: export all components into one library file",
                        "合并：所有元件输出到同一个库文件",
                    ),
                    HintArea::ExportToggles,
                    cx,
                ));
            }
            // Cadence symbols are always added to the library they go to.
            if target != "cadence" {
                toggles = toggles.child(components::hint(
                    components::selectable(
                        "toggle-append",
                        locale::t("Append", "追加"),
                        append,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                let next = !state.export_append;
                                state.set_export_append(next);
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ),
                    locale::t(
                        "Append: add to an existing library instead of overwriting",
                        "追加：向已有库文件追加，而不是覆盖",
                    ),
                    HintArea::ExportToggles,
                    cx,
                ));
            }
        }

        toggles = toggles
            .child(components::hint(
                components::selectable(
                    "toggle-continue",
                    locale::t("Continue On Error", "出错继续"),
                    continue_on_error,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            let next = !state.export_continue_on_error;
                            state.set_export_continue_on_error(next);
                        }
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                ),
                locale::t(
                    "Continue On Error: skip failed components, keep exporting",
                    "出错继续：跳过失败的元件，不中断导出",
                ),
                HintArea::ExportToggles,
                cx,
            ))
            .child(components::hint(
                components::selectable(
                    "toggle-force",
                    locale::t("Force", "强制"),
                    force,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            let next = !state.export_force;
                            state.set_export_force(next);
                        }
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                ),
                locale::t(
                    "Force: overwrite components that already exist",
                    "强制：覆盖库中已存在的元件",
                ),
                HintArea::ExportToggles,
                cx,
            ))
            .child(components::hint(
                components::selectable(
                    "toggle-english",
                    locale::t("English metadata", "英文元数据"),
                    english,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            let english = !state.export_lcsc_english;
                            state.set_export_lcsc_english(english);
                            state.bom_language =
                                if english { "english" } else { "chinese" }.to_string();
                        }
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                ),
                locale::t(
                    "English metadata: write component fields in English",
                    "英文元数据：元件属性字段使用英文",
                ),
                HintArea::ExportToggles,
                cx,
            ))
            .child(components::hint(
                components::selectable(
                    "toggle-remove-logo",
                    locale::t("Remove 3D logo", "去除 3D 标志"),
                    remove_logo,
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        if let Ok(mut state) = this.state.lock() {
                            let next = !state.export_remove_model_logo;
                            state.set_export_remove_model_logo(next);
                        }
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                ),
                locale::t(
                    "Remove 3D logo: rebuild 3D models without the EasyEDA logo; a model it cannot be removed from is exported as it is and listed",
                    "去除 3D 标志：重建 3D 模型并去除 EasyEDA 标志；无法去除的模型按原样导出并列出",
                ),
                HintArea::ExportToggles,
                cx,
            ));

        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.0))
            .child(components::section_header(
                locale::t("Export Settings", "导出设置"),
                locale::t("Defaults are saved automatically.", "设置会自动保存。"),
            ))
            .child(target_row);

        if target != "kicad" && target != "cadence" {
            // Altium's schematic library generation changed at AD 16: AD 8-15
            // write MinorVersion 1 (no UTF-8 parameters), AD 16 and later write
            // MinorVersion 2. Older AD crashes on the newer layout, so the
            // export has to say which format it writes. PcbLib is version-neutral.
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(components::fixed_label(locale::t(
                        "AD library version:",
                        "AD 库版本:",
                    )))
                    .child(components::hint(
                        components::selectable(
                            "ad-version-legacy",
                            locale::t(
                            "AD 8 – 15 (legacy format)",
                            "AD 8 – 15（旧版格式）",
                            ),
                            ad_version == AdLibVersion::Legacy,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                if let Ok(mut state) = this.state.lock() {
                                    state.export_ad_version = "legacy".to_string();
                                }
                                this.mark_config_dirty();
                                cx.notify();
                            }),
                        ),
                        locale::t(
                            "Legacy SchLib format (MinorVersion 1, no UTF-8 parameters). Use this for AD 8 - AD 15 (and older).",
                            "旧版 SchLib 格式（MinorVersion 1，无 UTF-8 参数）。AD 8 至 AD 15（及更早）请选这个。",
                        ),
                        HintArea::ExportToggles,
                        cx,
                    ))
                    .child(components::hint(
                        components::selectable(
                            "ad-version-modern",
                            locale::t("AD 16+ (current format)", "AD 16 及以后（新版格式）"),
                            ad_version == AdLibVersion::Modern,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                if let Ok(mut state) = this.state.lock() {
                                    state.export_ad_version = "modern".to_string();
                                }
                                this.mark_config_dirty();
                                cx.notify();
                            }),
                        ),
                        locale::t(
                            "Current SchLib format (MinorVersion 2) with UTF-8 parameters; for AD 16 and later (AD 16, 17, 18, 21 …). PcbLib is the same in every version.",
                            "新版 SchLib 格式（MinorVersion 2，含 UTF-8 参数），适用于 AD 16 及以后（AD 16、17、18、21…）。PcbLib 各版本通用。",
                        ),
                        HintArea::ExportToggles,
                        cx,
                    )),
            );
        }

        if target != "kicad" && target != "cadence" {
            // The fill can be "no colour", so its palette leads with the
            // candidate for that; the stroke always has a colour.
            let no_fill = components::none_color_candidate(
                "sch-fill-none",
                self.schematic_fill_color.is_none(),
                cx.listener(|this, _event: &ClickEvent, window, cx| {
                    this.clear_color(ColorSlot::Fill, window, cx);
                }),
            );
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.0))
                    .child(components::color_setting(
                        "sch-stroke-color",
                        locale::t("SCH stroke color:", "原理图描边颜色:"),
                        self.color_of(ColorSlot::Stroke),
                        &stroke_picker,
                        &stroke_input,
                        None,
                        cx,
                    ))
                    .child(components::color_setting(
                        "sch-fill-color",
                        locale::t("SCH fill color:", "原理图填充颜色:"),
                        self.color_of(ColorSlot::Fill),
                        &fill_picker,
                        &fill_input,
                        Some(no_fill),
                        cx,
                    )),
            );
        }

        // These options have no label of their own, so they lead with the same
        // gutter the labelled rows above use. Keeping the gutter outside the
        // wrapping row lines every wrapped line up with `Full` and `SchLib`,
        // rather than only the first.
        let toggles_row = div()
            .flex()
            .flex_row()
            .w_full()
            .gap(px(12.0))
            .child(components::label_gutter())
            .child(toggles);

        if target == "cadence" {
            body = self.cadence_rows(body, scope_row, toggles_row, window, cx);
        } else {
            body = body
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(components::fixed_label(locale::t(
                            "Export directory:",
                            "导出目录:",
                        )))
                        .child(
                            div()
                                .id("export-path-drop")
                                .flex_1()
                                // Drop a folder (or path) from the file manager to set
                                // the export directory.
                                .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                                    this.drop_chosen_path(FileDialogKind::PickFolder, paths, cx);
                                }))
                                .child(components::form_input(&path_input)),
                        )
                        .child(components::button(
                            "browse-export-dir",
                            locale::t("Browse", "浏览"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.start_file_dialog(FileDialogKind::PickFolder, cx);
                                cx.notify();
                            }),
                        ))
                        .child(components::hint(
                            components::button(
                                "open-export-dir",
                                locale::t("Open folder", "打开目录"),
                                true,
                                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                    let value = this.input_value(InputSlot::ExportPath, cx);
                                    this.open_path_box(&value, false, cx);
                                }),
                            ),
                            locale::t(
                                "Open the export directory entered in the path box",
                                "在文件管理器中打开路径框中输入的导出目录",
                            ),
                            HintArea::StatusBar,
                            cx,
                        )),
                )
                .child(scope_row)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(components::fixed_label(locale::t(
                            "Library name:",
                            "库名称:",
                        )))
                        .child(
                            div()
                                .w(px(320.0))
                                .child(components::form_input(&library_input)),
                        )
                        .child(
                            div()
                                .text_size(px(BODY))
                                .text_color(theme::muted())
                                .child(locale::t("Parallel jobs:", "并行任务数:")),
                        )
                        .child(
                            div()
                                .w(px(80.0))
                                .child(components::form_input_compact(&parallel_input)),
                        ),
                )
                .child(toggles_row);
        }

        // The explanation for a toggle sits directly under the row, where it is
        // next to the button it describes and has room to be read in full.
        //
        // The slot is always here, empty or not. Adding and removing the box
        // itself moved everything below it under the pointer, which took the
        // pointer off the button, which removed the box again: the hint and the
        // layout flickered for as long as the pointer rested on a toggle.
        let hint = match self.hover_hint.clone() {
            Some((HintArea::ExportToggles, hint)) => {
                components::status_box(hint, theme::primary()).into_any_element()
            }
            _ => div().into_any_element(),
        };
        body = body.child(div().h(px(34.0)).w_full().child(hint));

        components::section_fill(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(
                    div()
                        .id("export-settings-scroll")
                        .flex()
                        .flex_col()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_y_scrollbar()
                        .pr(px(16.0))
                        .child(body),
                ),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::failure_reason;
    use super::symbol_library;

    #[test]
    fn a_symbol_folder_stands_for_the_default_library_in_it() {
        assert_eq!(
            symbol_library(r"D:\Libs\symbols"),
            r"D:\Libs\symbols\Cadence_User_Libs.olb"
        );
        assert_eq!(
            symbol_library(r" D:\Libs\symbols\07_ICs.OLB "),
            r"D:\Libs\symbols\07_ICs.OLB"
        );
        assert_eq!(symbol_library("  "), "");
    }

    #[test]
    fn names_the_reason_a_run_failed() {
        let failed = "Status: Failed\nTarget: Altium\nElapsed: 0.01s\n\
            io error: Access is denied. (os error 5)\nTargets: Full\n\
            Output directory: C:/libs\nLibrary name: conn";
        assert_eq!(
            failure_reason(failed).as_deref(),
            Some("io error: Access is denied. (os error 5)")
        );
    }

    #[test]
    fn says_nothing_about_a_run_that_worked() {
        let ok = "Status: Success\nTarget: Altium\nElapsed: 1.00s\n\
            export Altium batch complete. Total: 1 | Skipped: 0 | Success: 1 | Failed: 0";
        assert_eq!(failure_reason(ok), None);
    }
}
