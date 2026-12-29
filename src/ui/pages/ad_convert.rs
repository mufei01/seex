//! AD 库版本转换页：拖入 `.SchLib`，识别格式版本，再按目标版本写出新库。

use std::path::{Path, PathBuf};

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::altium::version::{AdLibVersion, convert_schlib_file, detect_schlib};
use crate::ui::app::{FileDialogKind, HintArea, SeexUi};
use crate::ui::locale::Lang;
use crate::ui::{components, locale, theme};

const SMALL: f32 = 14.0;

impl SeexUi {
    /// 记录拖入/选择的文件并识别它的格式版本。
    pub(crate) fn pick_ad_convert_file(&mut self, path: &Path) {
        let path_string = crate::monitor::normalize_path_string(&path.to_string_lossy());
        self.ad_convert_path = path_string;
        self.ad_convert_output = None;
        self.ad_convert_info = None;
        match detect_schlib(path) {
            Ok(info) => {
                self.ad_convert_target = info.version;
                self.ad_convert_ok = true;
                self.ad_convert_message = Some(match locale::lang() {
                    Lang::En => format!(
                        "Detected {} (MinorVersion {}). Choose the version to convert to.",
                        info.version.label(),
                        info.minor_version
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "?".to_string())
                    ),
                    Lang::Zh => format!(
                        "已识别：{}（MinorVersion {}）。请选择要转换到的版本。",
                        version_label(info.version),
                        info.minor_version
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "?".to_string())
                    ),
                });
                self.ad_convert_info = Some(info);
            }
            Err(error) => {
                self.ad_convert_ok = false;
                self.ad_convert_message = Some(error.to_string());
            }
        }
    }

    /// 执行一次转换，输出到源文件同目录、带目标版本后缀的新文件。
    fn convert_ad_library(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.ad_convert_info.clone() else {
            self.show_toast_error(locale::t(
                "Drop a .SchLib file first.",
                "请先拖入一个 .SchLib 文件。",
            ));
            cx.notify();
            return;
        };
        if info.unknown_pin_layout {
            self.show_toast_error(locale::t(
                "This library contains pin records that cannot be converted safely.",
                "该库含有无法安全转换的引脚记录。",
            ));
            cx.notify();
            return;
        }
        let input = PathBuf::from(self.ad_convert_path.trim());
        let target = self.ad_convert_target;
        let stem = input
            .file_stem()
            .and_then(|value| value.to_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("library");
        let output = input.with_file_name(format!("{stem}_{}.SchLib", target.filename_tag()));
        match convert_schlib_file(&input, &output, target) {
            Ok(report) => {
                self.ad_convert_ok = true;
                self.ad_convert_message = Some(match locale::lang() {
                    Lang::En => format!(
                        "Converted {} component(s) ({} record(s) re-encoded) to {}. Saved to: {}",
                        report.components,
                        report.changed_components,
                        target.label(),
                        output.display()
                    ),
                    Lang::Zh => format!(
                        "已转换 {} 个元件（其中 {} 个元件记录被重编码）为{}。已保存到：{}",
                        report.components,
                        report.changed_components,
                        version_label(target),
                        output.display()
                    ),
                });
                self.ad_convert_output = Some(output);
            }
            Err(error) => {
                self.ad_convert_ok = false;
                self.ad_convert_message = Some(error.to_string());
                self.ad_convert_output = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn ad_convert_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let info = self.ad_convert_info.clone();
        let path_text = self.ad_convert_path.clone();
        let target = self.ad_convert_target;
        let message = self.ad_convert_message.clone();
        let message_ok = self.ad_convert_ok;
        let output = self.ad_convert_output.clone();

        let placeholder = path_text.trim().is_empty();
        let file_text = if placeholder {
            locale::t(
                "No file selected - drop a .SchLib here",
                "尚未选择文件 —— 把 .SchLib 拖到这里",
            )
            .to_string()
        } else {
            path_text.clone()
        };

        let drop_box = div()
            .id("ad-convert-drop")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .w_full()
            .px(px(14.0))
            .py(px(16.0))
            .bg(theme::field_bg())
            .border(px(2.0))
            .border_color(theme::border())
            .rounded(px(theme::RADIUS_SM))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                let Some(path) = paths.paths().first() else {
                    return;
                };
                this.pick_ad_convert_file(path);
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(px(20.0))
                    .text_color(if placeholder {
                        theme::muted()
                    } else {
                        theme::text_color()
                    })
                    .child(file_text),
            )
            .child(components::button(
                "ad-convert-browse",
                locale::t("Browse…", "浏览…"),
                true,
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.start_file_dialog(FileDialogKind::PickAdLibraryFile, cx);
                    cx.notify();
                }),
            ));

        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.0))
            .child(components::section_header(
                locale::t(
                    "AD Library Version Converter",
                    "AD 库版本转换",
                ),
                locale::t(
                    "Drop an Altium schematic library (.SchLib). seex reads its file format version and rewrites it in the format an older Altium Designer can open. Footprint libraries (.PcbLib) use the same format across AD versions and are not converted.",
                    "拖入 Altium 原理图库（.SchLib）。seex 会识别它的文件格式版本，并转换成旧版 Altium Designer 也能打开的格式。封装库（.PcbLib）在各 AD 版本间格式一致，无需转换。",
                ),
            ))
            .child(drop_box);

        if let Some(info) = &info {
            let detected = match locale::lang() {
                Lang::En => format!(
                    "{}  ·  {} component(s)  ·  {}",
                    info.format_summary(),
                    info.component_count,
                    version_label(info.version)
                ),
                Lang::Zh => format!(
                    "{}  ·  {} 个元件  ·  {}",
                    info.format_summary(),
                    info.component_count,
                    version_label(info.version)
                ),
            };
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .w_full()
                    .child(
                        div()
                            .text_size(px(18.0))
                            .text_color(theme::text_color())
                            .child(detected),
                    )
                    .child(div().text_size(px(SMALL)).text_color(theme::muted()).child(
                        match (locale::lang(), info.has_utf8_parameters) {
                            (Lang::En, true) => {
                                "The records carry %UTF8% companion parameters (AD 16+ style)."
                            }
                            (Lang::En, false) => {
                                "The records use only ANSI text (AD 8 - 15 style)."
                            }
                            (Lang::Zh, true) => "记录带有 %UTF8% 伴随参数（AD 16+ 写法）。",
                            (Lang::Zh, false) => "记录只使用 ANSI 文本（AD 8–15 写法）。",
                        },
                    )),
            );
            if info.unknown_pin_layout {
                body = body.child(components::status_box_wrapping(
                    locale::t(
                        "This file contains pin records of an earlier, unrecognised SchLib layout. It can be inspected but not converted safely.",
                        "该文件的引脚记录属于更早期、无法识别的 SchLib 布局，可以查看但不能安全转换。",
                    ),
                    theme::danger(),
                ));
            }

            let legacy_label = locale::t("AD 8 – 15 (legacy format)", "AD 8 – 15（旧版格式）");
            let modern_label = locale::t("AD 16+ (current format)", "AD 16 及以后（新版格式）");
            body = body
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(12.0))
                        .w_full()
                        .child(components::fixed_label(locale::t(
                            "Convert to:",
                            "转换为:",
                        )))
                        .child(components::selectable(
                            "ad-convert-target-legacy",
                            legacy_label,
                            target == AdLibVersion::Legacy,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.ad_convert_target = AdLibVersion::Legacy;
                                cx.notify();
                            }),
                        ))
                        .child(components::selectable(
                            "ad-convert-target-modern",
                            modern_label,
                            target == AdLibVersion::Modern,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.ad_convert_target = AdLibVersion::Modern;
                                cx.notify();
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
                        .child(components::label_gutter())
                        .child(components::hint(
                            components::primary_button(
                                "ad-convert-run",
                                locale::t("Convert", "开始转换"),
                                !info.unknown_pin_layout,
                                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                    this.convert_ad_library(cx);
                                }),
                            ),
                            locale::t(
                                "Write a converted copy next to the source file; the original is left untouched",
                                "在源文件旁写出转换后的副本，原文件不会被修改",
                            ),
                            HintArea::StatusBar,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(SMALL))
                                .text_color(theme::muted())
                                .child(locale::t(
                                    "The original library is left untouched; the converted copy is written next to it with a version suffix.",
                                    "原库不会被修改；转换结果以版本号后缀写在同目录下。",
                                )),
                        ),
                );
        }

        if let Some(message) = &message {
            let accent = if message_ok {
                theme::success()
            } else {
                theme::danger()
            };
            body = body.child(components::status_box_wrapping(message.clone(), accent));
        }
        if let Some(output) = &output {
            let output_text = output.to_string_lossy().to_string();
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(output_text.clone()),
                    )
                    .child(components::button(
                        "ad-convert-open-folder",
                        locale::t("Open folder", "打开目录"),
                        true,
                        cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                            this.open_path_box(&output_text, true, cx);
                        }),
                    )),
            );
        }

        div()
            .id("ad-convert-scroll")
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(components::section(body))
            .into_any_element()
    }
}

/// 版本在界面上的名字（按语言）。
fn version_label(version: AdLibVersion) -> &'static str {
    match (locale::lang(), version) {
        (Lang::En, AdLibVersion::Legacy) => "AD 8 – 15 (legacy format)",
        (Lang::En, AdLibVersion::Modern) => "AD 16+ (current format)",
        (Lang::Zh, AdLibVersion::Legacy) => "AD 8–15（旧版格式）",
        (Lang::Zh, AdLibVersion::Modern) => "AD 16+（新版格式）",
    }
}
