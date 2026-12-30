//! The BOM export page: import a workbook, preview its rows, and export each
//! part with the five fixed custom schematic parameters and three sibling
//! output folders.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::bom_export::{self, BomArtifactState, BomExportRequest};
use crate::ui::app::{FileDialogKind, InputSlot, SeexUi};
use crate::ui::locale::{self, Lang};
use crate::ui::{components, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut result: String = text.chars().take(limit.saturating_sub(1)).collect();
        result.push('…');
        result
    }
}

fn table_cell(text: impl Into<SharedString>, width: f32) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(px(SMALL))
        .text_color(theme::text_color())
        .child(text.into())
}

fn guide_cell(
    text: impl Into<SharedString>,
    width: Option<f32>,
    fill: Rgba,
    color: Rgba,
    strong: bool,
) -> Div {
    let cell = div()
        .flex()
        .items_center()
        .min_h(px(34.0))
        .px(px(8.0))
        .py(px(5.0))
        .border_r(px(1.0))
        .border_color(theme::border())
        .bg(fill)
        .whitespace_normal()
        .text_size(px(13.0))
        .text_color(color)
        .child(text.into());
    let cell = if strong {
        cell.font_weight(FontWeight::SEMIBOLD)
    } else {
        cell
    };
    match width {
        Some(width) => cell.w(px(width)).flex_shrink_0(),
        None => cell.flex_1().min_w(px(0.0)),
    }
}

fn artifact_status_chip(label: &'static str, state: BomArtifactState) -> Div {
    let state_text = match state {
        BomArtifactState::Checking => locale::t("Checking", "检测中"),
        BomArtifactState::Pending => locale::t("Pending", "待导出"),
        BomArtifactState::Exported => locale::t("Exported", "已导出"),
        BomArtifactState::Present => locale::t("Present", "存在"),
        BomArtifactState::Missing => locale::t("Missing", "缺失"),
        BomArtifactState::Failed => locale::t("Failed", "失败"),
    };
    let color = match state {
        BomArtifactState::Checking | BomArtifactState::Pending => theme::muted(),
        BomArtifactState::Exported | BomArtifactState::Present => theme::success(),
        BomArtifactState::Missing | BomArtifactState::Failed => theme::danger(),
    };
    div()
        .flex()
        .items_center()
        .px(px(5.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(theme::chip_bg(color))
        .border(px(1.0))
        .border_color(theme::border())
        .whitespace_nowrap()
        .text_size(px(12.0))
        .text_color(color)
        .child(format!("{label} {state_text}"))
}

impl SeexUi {
    /// Reads the workbook named in the BOM Excel box. Paths and rows are kept
    /// after a failed read so the user can correct the file and refresh again.
    pub(crate) fn reload_bom_rows(&mut self, cx: &mut Context<Self>) {
        let (path, mut output_path, target, parallel) = self
            .state
            .lock()
            .map(|state| {
                (
                    state.bom_excel_path.trim().to_string(),
                    state.bom_output_path.trim().to_string(),
                    state.bom_target.clone(),
                    state.export_parallel,
                )
            })
            .unwrap_or_default();
        if path != self.bom_excel_loaded_path {
            self.bom_excel_loaded_path = path.clone();
            if let Some(parent) = std::path::Path::new(&path)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                let parent = crate::monitor::normalize_path_string(&parent.to_string_lossy());
                if let Ok(mut state) = self.state.lock() {
                    state.bom_output_path = parent.clone();
                }
                output_path = parent;
                self.refresh_input(InputSlot::BomOutputPath);
                self.mark_config_dirty();
            }
        }
        if path.is_empty() {
            self.bom_rows.clear();
            self.bom_import_ok = false;
            self.bom_import_message = Some(
                locale::t(
                    "Choose a BOM Excel workbook first.",
                    "请先选择 BOM Excel 表格。",
                )
                .to_string(),
            );
            bom_export::cancel_bom_preflight(&self.bom_run);
            cx.notify();
            return;
        }
        let mut loaded_rows = false;
        match bom_export::read_bom_excel(std::path::Path::new(&path)) {
            Ok(rows) => {
                let count = rows.len();
                self.bom_rows = rows;
                self.bom_import_ok = true;
                loaded_rows = true;
                self.bom_import_message = Some(match locale::lang() {
                    Lang::En => format!(
                        "Loaded {count} BOM row(s) from row 3 onward. Availability check: schematic, footprint and datasheet show Missing when unavailable and Pending when available; 3D shows Present when a model exists and Missing when none exists. Click Export BOM libraries to export schematic, footprint and datasheet files; 3D is not written as a separate file; Altium's PcbLib keeps it embedded."
                    ),
                    Lang::Zh => {
                        format!(
                            "已读取 {count} 行 BOM 数据（第一行提示、第二行实例已跳过）；可下载性检测结果：原理图、封装、规格书不可获取的显示“缺失”，可获取的显示“待导出”；3D 存在时显示“存在”，不存在时显示“缺失”。点击“导出 BOM 库”导出原理图、封装和规格书；3D 不单独输出文件，Altium 封装库内嵌 3D 模型。"
                        )
                    }
                });
            }
            Err(error) => {
                self.bom_rows.clear();
                self.bom_import_ok = false;
                self.bom_import_message = Some(error);
            }
        }
        if loaded_rows {
            // First keep the verified "已导出" marks from disk. The background
            // availability probe then fills every unresolved item with
            // 待导出 / 缺失, and sets the 3D result to 存在 / 缺失.
            let saved_statuses = bom_export::load_saved_bom_statuses(&output_path);
            if let Ok(mut run) = self.bom_run.lock() {
                if run.running {
                    for (key, status) in saved_statuses {
                        run.row_statuses.entry(key).or_insert(status);
                    }
                } else {
                    run.exported_rows = saved_statuses
                        .iter()
                        .filter(|(_, status)| status.all_exported())
                        .map(|(key, _)| key.clone())
                        .collect();
                    run.row_statuses = saved_statuses;
                }
            }
            bom_export::spawn_bom_preflight(
                Arc::clone(&self.bom_run),
                self.bom_rows.clone(),
                path,
                target,
                output_path,
                parallel,
            );
        } else {
            bom_export::cancel_bom_preflight(&self.bom_run);
        }
        cx.notify();
    }

    /// Opens the workbook currently in the BOM Excel path box in the desktop's
    /// spreadsheet application so the user can edit it directly. The preview is
    /// refreshed from the file first.
    pub(crate) fn open_selected_bom_excel(&mut self, cx: &mut Context<Self>) {
        let path = self
            .state
            .lock()
            .map(|state| state.bom_excel_path.trim().to_string())
            .unwrap_or_default();
        if path.is_empty() {
            self.show_toast_error(locale::t(
                "Choose a BOM Excel workbook first.",
                "请先选择 BOM Excel 表格。",
            ));
            cx.notify();
            return;
        }
        let path_buf = PathBuf::from(&path);
        if !path_buf.is_file() {
            self.show_toast_error(format!("BOM Excel 文件不存在：{path}"));
            cx.notify();
            return;
        }
        self.reload_bom_rows(cx);
        if let Err(error) = crate::ui::files::open_file(&path_buf) {
            self.show_toast_error(format!("无法打开该BOM「{path}」：{error}"));
        }
        cx.notify();
    }

    pub(crate) fn open_bom_reference(&mut self, cx: &mut Context<Self>) {
        match bom_export::create_reference_working_copy() {
            Ok(copy) => {
                let copy_text = crate::monitor::normalize_path_string(&copy.to_string_lossy());
                let parent_text = copy
                    .parent()
                    .map(|parent| crate::monitor::normalize_path_string(&parent.to_string_lossy()))
                    .unwrap_or_default();
                if let Ok(mut state) = self.state.lock() {
                    state.bom_excel_path = copy_text.clone();
                    state.bom_output_path = parent_text;
                }
                self.refresh_input(InputSlot::BomExcelPath);
                self.refresh_input(InputSlot::BomOutputPath);
                self.bom_excel_loaded_path = copy_text.clone();
                self.bom_rows.clear();
                bom_export::cancel_bom_preflight(&self.bom_run);
                self.bom_import_ok = true;
                self.bom_import_message = Some(format!(
                    "已生成参考 BOM：{copy_text}。每次点击只生成这一份新文件，不会覆盖上一次；填写第三行后请点“刷新预览”。"
                ));
                self.mark_config_dirty();
                if let Err(error) = crate::ui::files::open_file(&copy) {
                    self.show_toast_error(format!(
                        "无法打开 BOM 可编辑样板「{}」：{error}",
                        copy.display()
                    ));
                } else {
                    self.show_toast_info(format!("已生成并打开参考 BOM：{}", copy.display()));
                }
            }
            Err(error) => self.show_toast_error(error),
        }
        cx.notify();
    }

    pub(crate) fn start_bom_export(&mut self, cx: &mut Context<Self>) {
        if self.bom_rows.is_empty() {
            self.show_toast_error(locale::t(
                "Choose a BOM workbook with at least one data row first.",
                "请先选择至少包含一行数据的 BOM 表格。",
            ));
            cx.notify();
            return;
        }
        let (target, output_path, workbook_path, parallel, ad_version) = match self.state.lock() {
            Ok(state) => (
                state.bom_target.clone(),
                state.bom_output_path.trim().to_string(),
                state.bom_excel_path.trim().to_string(),
                state.export_parallel,
                crate::altium::version::AdLibVersion::from_id(&state.bom_ad_version),
            ),
            Err(_) => return,
        };
        if output_path.is_empty() {
            self.show_toast_error(locale::t(
                "Choose a BOM export directory first.",
                "请先选择 BOM 导出目录。",
            ));
            cx.notify();
            return;
        }
        if target.eq_ignore_ascii_case("cadence") {
            self.show_toast_error("BOM 导出模式目前支持 Altium 和 KiCad");
            cx.notify();
            return;
        }
        let request = BomExportRequest {
            rows: self.bom_rows.clone(),
            workbook_path,
            target,
            output_dir: PathBuf::from(output_path),
            schematic_stroke_color: self.schematic_stroke_color,
            schematic_fill_color: self.schematic_fill_color,
            remove_model_logo: self
                .state
                .lock()
                .map(|state| state.export_remove_model_logo)
                .unwrap_or(true),
            parallel,
            ad_version,
        };
        bom_export::spawn_bom_export(Arc::clone(&self.bom_run), request);
        cx.notify();
    }

    pub(crate) fn bom_export_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (target, output_path, workbook_path, ad_version) = self
            .state
            .lock()
            .map(|state| {
                (
                    state.bom_target.clone(),
                    state.bom_output_path.clone(),
                    state.bom_excel_path.clone(),
                    crate::altium::version::AdLibVersion::from_id(&state.bom_ad_version),
                )
            })
            .unwrap_or_else(|_| {
                (
                    "altium".into(),
                    String::new(),
                    String::new(),
                    crate::altium::version::AdLibVersion::default(),
                )
            });
        let run = self
            .bom_run
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();
        let rows = self.bom_rows.clone();
        let row_statuses = run.row_statuses.clone();
        let import_message = self.bom_import_message.clone();
        let import_ok = self.bom_import_ok;
        let running = run.running;

        let excel_input = self.input(InputSlot::BomExcelPath, window, cx);
        let output_input = self.input(InputSlot::BomOutputPath, window, cx);
        let reference_button = components::button(
            "bom-open-reference",
            locale::t("Generate reference BOM", "生成参考BOM"),
            true,
            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.open_bom_reference(cx);
            }),
        );

        // ── Run panel ───────────────────────────────────────────────────────
        let mut run_panel = div().flex().flex_col().w_full().gap(px(8.0)).child(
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
                            "BOM export mode",
                            "BOM 导出模式",
                        )))
                        .child(components::metric_pill(
                            locale::t("Rows loaded", "已读取行数"),
                            rows.len(),
                            theme::primary(),
                        )),
                )
                .child(reference_button)
                .child(components::primary_button(
                    "bom-export-run",
                    if running {
                        locale::t("Running…", "正在导出…")
                    } else {
                        locale::t("Export BOM libraries", "导出 BOM 库")
                    },
                    !rows.is_empty() && !running && !output_path.trim().is_empty(),
                    cx.listener(|this, _event: &ClickEvent, _window, cx| {
                        this.start_bom_export(cx);
                        cx.notify();
                    }),
                )),
        );
        if running {
            let value = if run.total > 0 {
                run.current as f32 / run.total as f32
            } else {
                0.05
            };
            run_panel = run_panel.child(components::progress_bar(
                value.clamp(0.0, 1.0),
                run.message.clone(),
            ));
        }
        if run.checking && !running {
            run_panel = run_panel.child(components::status_box(
                run.check_message.clone().unwrap_or_else(|| {
                    locale::t("Checking downloads…", "正在检测可下载性…").to_string()
                }),
                theme::primary(),
            ));
        }
        if let Some(result) = &run.result {
            let success = result.starts_with("Status: Success");
            let accent = if success {
                theme::success()
            } else {
                theme::danger()
            };
            let first = result.lines().next().unwrap_or("Status: Failed");
            run_panel = run_panel
                .child(components::status_box(first.to_string(), accent))
                .child(
                    div()
                        .w_full()
                        .max_h(px(150.0))
                        .overflow_y_scrollbar()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .children(result.lines().skip(1).map(|line| {
                            div()
                                .w_full()
                                .whitespace_normal()
                                .text_size(px(SMALL))
                                .text_color(
                                    if line.starts_with("失败")
                                        || line.starts_with("缺失")
                                        || line.starts_with("规格书未保存")
                                    {
                                        theme::danger()
                                    } else {
                                        theme::text_color()
                                    },
                                )
                                .child(line.to_string())
                        })),
                );
        }
        if !run.output_dir.trim().is_empty() {
            let folder = run.output_dir.clone();
            run_panel = run_panel.child(components::button(
                "bom-open-batch-folder",
                locale::t("Open this export folder ↗", "打开本次导出目录 ↗"),
                true,
                cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    if let Err(error) = crate::ui::files::open_folder(&folder) {
                        let prefix: SharedString =
                            locale::t("Folder not found: ", "目录不存在：").into();
                        this.show_toast_error(format!("{prefix}{error}"));
                    }
                    cx.notify();
                }),
            ));
        }
        let run_panel = components::section(run_panel);

        // ── Paths and workbook import ───────────────────────────────────────
        let mut path_panel = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.0))
            .child(components::panel_title(locale::t(
                "BOM workbook and paths",
                "BOM 数据与路径",
            )))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        div()
                            .w(px(128.0))
                            .flex_shrink_0()
                            .text_size(px(BODY))
                            .text_color(theme::muted())
                            .child(locale::t("BOM Excel:", "BOM Excel:")),
                    )
                    .child(
                        div()
                            .id("bom-excel-drop")
                            .flex_1()
                            .min_w(px(0.0))
                            // Drop the BOM workbook from the file manager.
                            .on_drop(cx.listener(
                                |this, paths: &ExternalPaths, _window, cx| {
                                    this.drop_chosen_path(
                                        FileDialogKind::PickBomExcel,
                                        paths,
                                        cx,
                                    );
                                },
                            ))
                            .child(components::form_input(&excel_input)),
                    )
                    .child(components::button(
                        "bom-browse-excel",
                        locale::t("Browse…", "浏览…"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_file_dialog(FileDialogKind::PickBomExcel, cx);
                            cx.notify();
                        }),
                    ))
                    .child(components::button(
                        "bom-open-excel",
                        locale::t("Open this BOM", "打开该BOM"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.open_selected_bom_excel(cx);
                        }),
                    ))
                    .child(components::button(
                        "bom-refresh-excel",
                        locale::t("Refresh preview", "刷新预览"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.reload_bom_rows(cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(
                        div()
                            .w(px(128.0))
                            .flex_shrink_0()
                            .text_size(px(BODY))
                            .text_color(theme::muted())
                            .child(locale::t("Export path:", "导出路径:")),
                    )
                    .child(
                        div()
                            .id("bom-output-drop")
                            .flex_1()
                            .min_w(px(0.0))
                            .on_drop(cx.listener(
                                |this, paths: &ExternalPaths, _window, cx| {
                                    this.drop_chosen_path(
                                        FileDialogKind::PickBomOutputFolder,
                                        paths,
                                        cx,
                                    );
                                },
                            ))
                            .child(components::form_input(&output_input)),
                    )
                    .child(components::button(
                        "bom-browse-output",
                        locale::t("Browse…", "浏览…"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_file_dialog(FileDialogKind::PickBomOutputFolder, cx);
                            cx.notify();
                        }),
                    ))
                    .child(components::button(
                        "bom-open-output",
                        locale::t("Open path", "打开路径"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            let value = this.input_value(InputSlot::BomOutputPath, cx);
                            this.open_path_box(&value, false, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(locale::t("EDA target:", "EDA 目标:")),
                    )
                    .child(components::selectable(
                        "bom-target-altium",
                        "Altium",
                        target != "kicad",
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                state.bom_target = "altium".to_string();
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ))
                    .child(components::selectable(
                        "bom-target-kicad",
                        "KiCad",
                        target == "kicad",
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                state.bom_target = "kicad".to_string();
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(locale::t(
                                "Each export first creates a new batch folder inside the export path, then puts schematic libraries, footprint libraries and datasheets inside it. Altium footprints keep their 3D model embedded; no separate 3D file is written. Refresh preview checks whether a model is downloadable.",
                                "每次导出会先在导出路径下新建一个批次文件夹，再在它里面创建原理图库、封装库、规格书三个文件夹。Altium 封装库内嵌 3D 模型，不单独输出 3D 文件；刷新预览会检测是否能下载到 3D 模型。",
                            )),
                    ),
            );
        if target != "kicad" {
            // BOM export writes Altium schematic libraries too; the same
            // AD 8-15 / AD 16+ choice applies here.
            path_panel = path_panel.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(locale::t("AD library version:", "AD 库版本:")),
                    )
                    .child(components::selectable(
                        "bom-ad-version-legacy",
                        locale::t(
                            "AD 8 – 15 (legacy format)",
                            "AD 8 – 15（旧版格式）",
                        ),
                        ad_version == crate::altium::version::AdLibVersion::Legacy,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                state.bom_ad_version = "legacy".to_string();
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ))
                    .child(components::selectable(
                        "bom-ad-version-modern",
                        locale::t("AD 16+ (current format)", "AD 16 及以后（新版格式）"),
                        ad_version == crate::altium::version::AdLibVersion::Modern,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            if let Ok(mut state) = this.state.lock() {
                                state.bom_ad_version = "modern".to_string();
                            }
                            this.mark_config_dirty();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.0))
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(locale::t(
                                "AD 8-15 use MinorVersion 1 (legacy); AD 16 and later use MinorVersion 2 with UTF-8 parameters. Applies to the .SchLib files; .PcbLib is version-neutral.",
                                "AD 8 至 AD 15 用 MinorVersion 1（旧版）；AD 16 及以后用带 UTF-8 参数的 MinorVersion 2。只影响 .SchLib；.PcbLib 各版本通用。",
                            )),
                    ),
            );
        }
        if let Some(message) = &import_message {
            let accent = if import_ok {
                theme::success()
            } else {
                theme::danger()
            };
            path_panel = path_panel.child(components::status_box_wrapping(message.clone(), accent));
        }
        let path_panel = components::section(path_panel);

        // ── The reference BOM shown as an Excel-like table ──────────────────
        let row_number_width = 36.0;
        let col_a_width = 165.0;
        let col_b_width = 100.0;
        let col_c_width = 195.0;
        let col_e_width = 130.0;
        let header_fill = rgb(0xFFD6E4);
        let header_color = rgb(0x2A2230);
        let example_fill = rgb(0xFFF6DA);
        let label_fill = theme::field_bg();
        let input_fill = theme::surface();

        let mut letters_row = div()
            .flex()
            .flex_row()
            .w_full()
            .border_b(px(1.0))
            .border_color(theme::border())
            .child(
                guide_cell("", Some(row_number_width), label_fill, theme::muted(), true)
                    .justify_center(),
            );
        for (letter, width) in [
            ("A", Some(col_a_width)),
            ("B", Some(col_b_width)),
            ("C", Some(col_c_width)),
            ("D", None),
            ("E", Some(col_e_width)),
        ] {
            letters_row = letters_row.child(
                guide_cell(letter, width, label_fill, theme::muted(), true).justify_center(),
            );
        }

        let guide_row = |number: &str,
                         a: &str,
                         b: &str,
                         c: &str,
                         d: &str,
                         e: &str,
                         fill: Rgba,
                         color: Rgba,
                         strong: bool| {
            div()
                .flex()
                .flex_row()
                .w_full()
                .border_b(px(1.0))
                .border_color(theme::border())
                .child(
                    guide_cell(
                        number,
                        Some(row_number_width),
                        label_fill,
                        theme::muted(),
                        false,
                    )
                    .justify_center(),
                )
                .child(guide_cell(a, Some(col_a_width), fill, color, strong))
                .child(guide_cell(b, Some(col_b_width), fill, color, strong))
                .child(guide_cell(c, Some(col_c_width), fill, color, strong))
                .child(guide_cell(d, None, fill, color, strong))
                .child(guide_cell(e, Some(col_e_width), fill, color, strong))
        };

        let guide_grid = div()
            .flex()
            .flex_col()
            .w_full()
            .overflow_hidden()
            .rounded(px(theme::RADIUS_SM))
            .border(px(1.0))
            .border_color(theme::border())
            .child(letters_row)
            .child(guide_row(
                "1",
                bom_export::REFERENCE_HEADER_ROW[0],
                bom_export::REFERENCE_HEADER_ROW[1],
                bom_export::REFERENCE_HEADER_ROW[2],
                bom_export::REFERENCE_HEADER_ROW[3],
                bom_export::REFERENCE_HEADER_ROW[4],
                header_fill,
                header_color,
                true,
            ))
            .child(guide_row(
                "2",
                bom_export::REFERENCE_EXAMPLE_ROW[0],
                bom_export::REFERENCE_EXAMPLE_ROW[1],
                bom_export::REFERENCE_EXAMPLE_ROW[2],
                bom_export::REFERENCE_EXAMPLE_ROW[3],
                bom_export::REFERENCE_EXAMPLE_ROW[4],
                example_fill,
                header_color,
                false,
            ))
            .child(guide_row(
                "3",
                bom_export::REFERENCE_INPUT_ROW[0],
                bom_export::REFERENCE_INPUT_ROW[1],
                bom_export::REFERENCE_INPUT_ROW[2],
                bom_export::REFERENCE_INPUT_ROW[3],
                bom_export::REFERENCE_INPUT_ROW[4],
                input_fill,
                theme::text_color(),
                false,
            ));

        let guide_panel = components::section(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(6.0))
                .child(components::section_header(
                    locale::t("How to fill the BOM", "BOM 填写说明"),
                    locale::t(
                        "This is the reference BOM exactly as a spreadsheet: row 1 is the header (keep it), row 2 is the example (keep it), and real data starts at row 3. Rows 1 and 2 are not imported.",
                        "下面就是参考 BOM 的表格内容：第 1 行是表头（请保留），第 2 行是实例（请保留），第 3 行起填写真实数据；第 1、2 行不会被导入。",
                    ),
                ))
                .child(guide_grid)
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "C column: letters only, the software appends the English question mark automatically (J → J?, U → U?). D column: the whole cell is copied to Design Item ID; the text before the first comma is the part number (output library name), and the text before the second comma is Description. E column is an optional note and is ignored.",
                            "C 列只填英文字母，软件自动补英文问号（J → J?、U → U?）；D 列整格原样写入 Design Item ID，第一个逗号前为料号（输出库名），第二个逗号前为 Description；E 列备注导入时忽略。",
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "Generate reference BOM always creates a new file on the Desktop and never overwrites a previous copy.",
                            "点击顶部「生成参考BOM」会在桌面新建一份独立表格，每次生成都不会覆盖之前生成的副本。",
                        )),
                ),
        );

        // ── Loaded rows preview ─────────────────────────────────────────────
        let mut preview_body =
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(8.0))
                .child(components::panel_title(locale::t(
                    "Imported rows",
                    "导入预览",
                )));
        if rows.is_empty() {
            preview_body = preview_body.child(components::empty_state(locale::t(
                "No rows loaded yet. Fill the reference workbook from row 3, choose the Excel above, then use Refresh preview after editing.",
                "尚未读取数据。请从参考表第三行开始填写，在上方选择 Excel；修改后可点“刷新预览”。",
            )));
        } else {
            preview_body = preview_body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .px(px(8.0))
                    .py(px(4.0))
                    .border_b(px(1.0))
                    .border_color(theme::border())
                    .child(table_cell("Excel", 44.0))
                    .child(table_cell(locale::t("Hierarchy", "层次"), 100.0))
                    .child(table_cell(locale::t("LCSC ID", "嘉立创编号"), 96.0))
                    .child(table_cell(locale::t("Pin prefix", "管脚号命名"), 84.0))
                    .child(table_cell(locale::t("Part number", "料号"), 128.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(SMALL))
                            .text_color(theme::text_color())
                            .child(locale::t("Detailed parameters", "具体参数")),
                    )
                    .child(table_cell(locale::t("Output name", "输出库名"), 132.0))
                    .child(table_cell(locale::t("Export status", "导出状态"), 332.0)),
            );
            let row_elements = rows.iter().enumerate().map(|(index, row)| {
                let stripe = if index % 2 == 0 {
                    theme::row_bg()
                } else {
                    theme::surface()
                };
                let status_key =
                    bom_export::bom_status_key(&workbook_path, &target, &output_path, row);
                let statuses = row_statuses.get(&status_key).copied().unwrap_or_default();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .bg(stripe)
                    .child(table_cell(row.excel_row.to_string(), 44.0))
                    .child(table_cell(truncate(&row.hierarchy, 30), 100.0))
                    .child(table_cell(row.lcsc_id.clone(), 96.0))
                    .child(table_cell(
                        if row.pin_prefix.is_empty() {
                            "-".to_string()
                        } else {
                            row.pin_prefix.clone()
                        },
                        84.0,
                    ))
                    .child(table_cell(truncate(&row.part_number, 40), 128.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(SMALL))
                            .text_color(theme::text_color())
                            // Keep the complete description passed to the
                            // view; long text is clipped by the column, not
                            // shortened in the data.
                            .child(row.detail.clone()),
                    )
                    .child(table_cell(row.library_name(), 132.0))
                    .child(
                        div()
                            .w(px(332.0))
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(3.0))
                            .child(artifact_status_chip(
                                locale::t("Schematic", "原理图"),
                                statuses.schematic,
                            ))
                            .child(artifact_status_chip(
                                locale::t("Footprint", "封装"),
                                statuses.footprint,
                            ))
                            .child(artifact_status_chip("3D", statuses.model_3d))
                            .child(artifact_status_chip(
                                locale::t("Datasheet", "规格书"),
                                statuses.datasheet,
                            )),
                    )
            });
            preview_body = preview_body.child(
                div()
                    .id("bom-rows-scroll")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_h(px(220.0))
                    .overflow_y_scrollbar()
                    .pr(px(12.0))
                    .children(row_elements),
            );
        }
        let preview_panel = components::section(preview_body);

        let page = div()
            .id("bom-export-page")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(run_panel)
            .child(path_panel)
            .child(guide_panel)
            .child(preview_panel);
        page.into_any_element()
    }
}
