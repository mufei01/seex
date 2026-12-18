//! The standalone soldering-map page: choose an Altium `.PcbDoc`, read it
//! natively, and generate the interactive HTML BOM without opening Altium.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::ibom;
use crate::ui::app::{FileDialogKind, InputSlot, SeexUi};
use crate::ui::locale;
use crate::ui::{components, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;

impl SeexUi {
    pub(crate) fn start_wave_generation(&mut self, cx: &mut Context<Self>) {
        let (pcb, mut output) = match self.state.lock() {
            Ok(state) => (
                state.wave_pcb_path.trim().to_string(),
                state.wave_output_path.trim().to_string(),
            ),
            Err(_) => return,
        };
        if pcb.is_empty() {
            self.show_toast_error(locale::t(
                "Choose an Altium PCB file (.PcbDoc) first.",
                "请先选择 Altium PCB 文件（.PcbDoc）。",
            ));
            cx.notify();
            return;
        }
        if pcb != self.wave_pcb_loaded_path {
            self.wave_pcb_loaded_path = pcb.clone();
            if let Some(parent) = Path::new(&pcb)
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                output = crate::monitor::normalize_path_string(&parent.to_string_lossy());
                if let Ok(mut state) = self.state.lock() {
                    state.wave_output_path = output.clone();
                }
                self.refresh_input(InputSlot::WaveOutputPath);
                self.mark_config_dirty();
            }
        }
        if output.is_empty() {
            let default_dir = ibom::default_output_dir(Path::new(&pcb));
            let text = crate::monitor::normalize_path_string(&default_dir.to_string_lossy());
            if let Ok(mut state) = self.state.lock() {
                state.wave_output_path = text.clone();
            }
            self.refresh_input(InputSlot::WaveOutputPath);
            output = text;
        }
        ibom::spawn_ibom_generation(
            Arc::clone(&self.ibom_run),
            PathBuf::from(pcb),
            PathBuf::from(output),
        );
        cx.notify();
    }

    pub(crate) fn wave_bom_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let run = self
            .ibom_run
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();
        let running = run.running;
        let pcb_input = self.input(InputSlot::WavePcbPath, window, cx);
        let output_input = self.input(InputSlot::WaveOutputPath, window, cx);

        let mut run_panel = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(8.0))
            .child(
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
                                "Interactive PCB soldering map",
                                "PCB 焊接图（Interactive HTML BOM）",
                            ))),
                    )
                    .child(components::primary_button(
                        "wave-generate",
                        if running {
                            locale::t("Generating…", "正在生成…")
                        } else {
                            locale::t("Generate soldering map", "生成焊接图")
                        },
                        !running,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_wave_generation(cx);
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
                        "Reads Altium Designer .PcbDoc files directly — no Altium installation or running AD is required. The generated HTML works offline. Move the pointer over a track or pad to highlight its whole net; moving away clears the highlight.",
                        "直接读取 Altium Designer 的 .PcbDoc 文件，无需安装或打开 AD；生成的 HTML 离线可用，可交互高亮器件并导出 BOM。鼠标移到走线或焊盘上会高亮整条网络，移开后取消高亮。",
                    )),
            );
        if running {
            run_panel = run_panel.child(components::progress_bar(
                if run.message.contains("解析") {
                    0.55
                } else {
                    0.1
                },
                run.message.clone(),
            ));
        }
        if let Some(result) = &run.result {
            let accent = if run.success {
                theme::success()
            } else {
                theme::danger()
            };
            let first = result.lines().next().unwrap_or("Status: Failed");
            run_panel = run_panel
                .child(components::status_box(first.to_string(), accent))
                .child(div().w_full().flex().flex_col().gap(px(1.0)).children(
                    result.lines().skip(1).map(|line| {
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(SMALL))
                            .text_color(theme::text_color())
                            .child(line.to_string())
                    }),
                ));
            if let Some(path) = &run.html_path {
                let path = path.clone();
                let folder = Path::new(&path)
                    .parent()
                    .map(|parent| parent.to_string_lossy().to_string())
                    .unwrap_or_default();
                let open_html = components::button(
                    "wave-open-html",
                    locale::t("Open soldering map ↗", "打开焊接图 ↗"),
                    true,
                    cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        if let Err(error) = crate::ui::files::open_file(Path::new(&path)) {
                            let prefix: SharedString =
                                locale::t("Cannot open file: ", "无法打开文件：").into();
                            this.show_toast_error(format!("{prefix}{error}"));
                        }
                        cx.notify();
                    }),
                );
                let open_folder = components::button(
                    "wave-open-batch-folder",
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
                );
                run_panel = run_panel.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(open_html)
                        .child(open_folder),
                );
            }
        }
        let run_panel = components::section(run_panel);

        let input_panel = components::section(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(10.0))
                .child(components::section_header(
                    locale::t("PCB file and export directory", "PCB 文件与导出目录"),
                    locale::t(
                        "Select a .PcbDoc, then generate. Each export creates a new folder under the export path and writes <PCB name>_焊接图.html inside it.",
                        "选择对应的 .PcbDoc 后即可生成；每次导出会在导出路径下新建一个批次文件夹，里面写入「<PCB 文件名>_焊接图.html」。",
                    ),
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .w_full()
                        .child(
                            div()
                                .w(px(118.0))
                                .flex_shrink_0()
                                .text_size(px(BODY))
                                .text_color(theme::muted())
                                .child(locale::t("PCB file:", "PCB 文件:")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(components::form_input(&pcb_input)),
                        )
                        .child(components::button(
                            "wave-browse-pcb",
                            locale::t("Choose PCB…", "选择 PCB…"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.start_file_dialog(FileDialogKind::PickPcbFile, cx);
                                cx.notify();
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
                                .w(px(118.0))
                                .flex_shrink_0()
                                .text_size(px(BODY))
                                .text_color(theme::muted())
                                .child(locale::t("Export path:", "导出路径:")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(components::form_input(&output_input)),
                        )
                        .child(components::button(
                            "wave-browse-output",
                            locale::t("Browse…", "浏览…"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.start_file_dialog(
                                    FileDialogKind::PickWaveOutputFolder,
                                    cx,
                                );
                                cx.notify();
                            }),
                        ))
                        .child(components::button(
                            "wave-open-output",
                            locale::t("Open export directory", "打开导出目录"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                let value = this.input_value(InputSlot::WaveOutputPath, cx);
                                this.open_path_box(&value, false, cx);
                            }),
                        )),
                ),
        );

        let page = div()
            .id("wave-bom-page")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(run_panel)
            .child(input_panel);
        page.into_any_element()
    }
}
