//! The standalone soldering-map page: choose an Altium `.PcbDoc`, read it
//! natively, and generate the interactive HTML BOM without opening Altium.
//!
//! Its settings panel mirrors the General and HTML-defaults tabs of the
//! reference InteractiveHtmlBomForAD dialog. Every option is kept in the
//! config and written into the generated HTML when the map is generated.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::*;
use gpui_component::scroll::ScrollableElement;
use gpui_component::slider::{Slider, SliderEvent, SliderState, SliderValue};

use crate::ibom::{self, WaveBomOptions};
use crate::ui::app::{FileDialogKind, InputSlot, SeexUi, WaveSettingsTab};
use crate::ui::locale;
use crate::ui::{components, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;

impl SeexUi {
    /// Applies one option change, marks the config dirty for its delayed save,
    /// and repaints.
    fn wave_update_options(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut WaveBomOptions),
    ) {
        if let Ok(mut state) = self.state.lock() {
            update(&mut state.wave_bom);
        }
        self.mark_config_dirty();
        cx.notify();
    }

    /// The rotation slider emits one change per moved step; only write and
    /// repaint when the rounded degree value really changed.
    fn wave_set_board_rotation(&mut self, degrees: i32, cx: &mut Context<Self>) {
        let degrees = degrees.clamp(-180, 180);
        let changed = self
            .state
            .lock()
            .map(|mut state| {
                if state.wave_bom.board_rotation == degrees {
                    false
                } else {
                    state.wave_bom.board_rotation = degrees;
                    true
                }
            })
            .unwrap_or(false);
        if changed {
            self.mark_config_dirty();
            cx.notify();
        }
    }

    /// One checkbox bound to a boolean field of [`WaveBomOptions`]. The toggle
    /// function is a plain `fn` pointer so each row can flip its own field.
    fn wave_option_checkbox(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        enabled: bool,
        toggle: fn(&mut WaveBomOptions),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        components::checkbox(
            id,
            label,
            checked,
            enabled,
            cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.wave_update_options(cx, toggle);
            }),
        )
    }

    /// One radio-style choice (drawn as a selectable pill like the other choice
    /// rows in the app) bound to a field of [`WaveBomOptions`].
    fn wave_option_choice(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        choose: fn(&mut WaveBomOptions),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        components::selectable(
            id,
            label,
            selected,
            cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.wave_update_options(cx, choose);
            }),
        )
    }

    pub(crate) fn start_wave_generation(&mut self, cx: &mut Context<Self>) {
        let (pcb, mut output, options) = match self.state.lock() {
            Ok(state) => (
                state.wave_pcb_path.trim().to_string(),
                state.wave_output_path.trim().to_string(),
                state.wave_bom.normalized(),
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
            options,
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
        let options = self
            .state
            .lock()
            .map(|state| state.wave_bom.normalized())
            .unwrap_or_default();
        let pcb_input = self.input(InputSlot::WavePcbPath, window, cx);
        let output_input = self.input(InputSlot::WaveOutputPath, window, cx);
        let checkboxes_input = self.input(InputSlot::WaveCheckboxes, window, cx);

        // The slider is a gpui-component entity with its own state, so it is
        // created once and subscribed to like the text boxes. Its config value
        // is in degrees (-180..180), which is exactly what the generated viewer
        // expects for `config.board_rotation`.
        let rotation_slider = if let Some(slider) = self.wave_rotation_slider.clone() {
            slider
        } else {
            let initial = options.board_rotation as f32;
            let slider = cx.new(|_cx| {
                SliderState::new()
                    .min(-180.0)
                    .max(180.0)
                    .step(1.0)
                    .default_value(initial)
            });
            let subscription = cx.subscribe_in(
                &slider,
                window,
                |this, _slider: &Entity<SliderState>, event: &SliderEvent, _window, cx| {
                    let value = match event {
                        SliderEvent::Change(value) | SliderEvent::Release(value) => value,
                    };
                    if let SliderValue::Single(value) = value {
                        this.wave_set_board_rotation(value.round() as i32, cx);
                    }
                },
            );
            self._input_subscriptions.push(subscription);
            self.wave_rotation_slider = Some(slider.clone());
            slider
        };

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
                                .id("wave-pcb-drop")
                                .flex_1()
                                .min_w(px(0.0))
                                .on_drop(cx.listener(
                                    |this, paths: &ExternalPaths, _window, cx| {
                                        this.drop_chosen_path(
                                            FileDialogKind::PickPcbFile,
                                            paths,
                                            cx,
                                        );
                                    },
                                ))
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
                                .id("wave-output-drop")
                                .flex_1()
                                .min_w(px(0.0))
                                .on_drop(cx.listener(
                                    |this, paths: &ExternalPaths, _window, cx| {
                                        this.drop_chosen_path(
                                            FileDialogKind::PickWaveOutputFolder,
                                            paths,
                                            cx,
                                        );
                                    },
                                ))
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

        // ── Soldering-map settings (reference dialog's General / HTML defaults) ──
        let group_title = |en: &'static str, zh: &'static str| -> Div {
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_color())
                .child(locale::t(en, zh))
        };
        let group_hint = |en: &'static str, zh: &'static str| -> Div {
            div()
                .w_full()
                .whitespace_normal()
                .text_size(px(SMALL))
                .text_color(theme::muted())
                .child(locale::t(en, zh))
        };

        let general_tab = self.wave_settings_tab == WaveSettingsTab::General;
        let mut settings_body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.0))
            .child(components::section_header(
                locale::t("Soldering-map settings", "焊接图设置"),
                locale::t(
                    "These options are saved in the config and written into the generated HTML. Change them here, then generate the soldering map again.",
                    "这些选项会保存到配置，并在下次点击「生成焊接图」时写入 HTML；修改后重新生成即可生效。",
                ),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(components::selectable(
                        "wave-tab-general",
                        locale::t("General", "常规设置"),
                        general_tab,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.wave_settings_tab = WaveSettingsTab::General;
                            cx.notify();
                        }),
                    ))
                    .child(components::selectable(
                        "wave-tab-html",
                        locale::t("HTML defaults", "HTML 默认设置"),
                        !general_tab,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.wave_settings_tab = WaveSettingsTab::HtmlDefaults;
                            cx.notify();
                        }),
                    )),
            );

        if general_tab {
            let additional = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("Additional PCB data", "附加 PCB 数据"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-include-tracks",
                            locale::t("Include tracks/solid polygons", "包含走线/实心铺铜"),
                            options.include_tracks_polygons,
                            true,
                            |o| o.include_tracks_polygons = !o.include_tracks_polygons,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-include-hatched",
                            locale::t("Include hatched", "包含网格铺铜"),
                            false,
                            false,
                            |_| {},
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-include-vias",
                            locale::t("Include vias", "包含过孔"),
                            options.include_vias,
                            true,
                            |o| o.include_vias = !o.include_vias,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-include-nets",
                            locale::t("Include nets", "包含网络（网络表和悬停高亮）"),
                            options.include_nets,
                            true,
                            |o| o.include_nets = !o.include_nets,
                            cx,
                        )),
                )
                .child(group_hint(
                    "“Include hatched” is greyed out because hatched pours are not supported, same as the reference plug-in. Turning off tracks/solid polygons removes both copper tracks and pours from the HTML; turning off nets removes the netlist and net highlighting.",
                    "「包含网格铺铜」与参考插件一样不支持网格铺铜，因此置灰。取消「包含走线/实心铺铜」会同时隐藏走线和铺铜；取消「包含网络」会移除网络表和网络高亮。",
                ));

            let blacklist = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("Component blacklist", "元件黑名单"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-blacklist-dnp",
                            locale::t(
                                "Component with \"DNP\",\"~\" comment",
                                "注释为 \"DNP\" 或 \"~\" 的元件",
                            ),
                            options.blacklist_dnp,
                            true,
                            |o| o.blacklist_dnp = !o.blacklist_dnp,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-blacklist-one-pad",
                            locale::t("Component with 1 pad", "只有 1 个焊盘的元件"),
                            options.blacklist_one_pad,
                            true,
                            |o| o.blacklist_one_pad = !o.blacklist_one_pad,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-blacklist-th",
                            locale::t("Component of th", "插件通孔元件（TH）"),
                            options.blacklist_th,
                            true,
                            |o| o.blacklist_th = !o.blacklist_th,
                            cx,
                        )),
                )
                .child(group_hint(
                    "A blacklisted part is still drawn and highlighted on the board, but it is left out of the BOM tables and the placement statistics.",
                    "被列入黑名单的元件仍会画在板图上并可高亮，只是不列入 BOM 表和贴装统计。",
                ));

            let outline = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("PCB outline layer", "PCB 板框层"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(self.wave_option_choice(
                            "wave-outline-keepout",
                            locale::t("Keep out layer", "Keep-Out 层"),
                            !options.outline_mechanical1,
                            |o| o.outline_mechanical1 = false,
                            cx,
                        ))
                        .child(self.wave_option_choice(
                            "wave-outline-mech1",
                            locale::t("Mechanical 1", "机械层 1（Mechanical 1）"),
                            options.outline_mechanical1,
                            |o| o.outline_mechanical1 = true,
                            cx,
                        )),
                )
                .child(group_hint(
                    "The board outline is read from tracks and arcs on this layer. When the chosen layer has none, the board shape stored in Board6 is used instead.",
                    "板框从所选层上的走线和圆弧读取；所选层没有图元时，回退到 Board6 中保存的板形。",
                ));

            settings_body = settings_body
                .child(additional)
                .child(blacklist)
                .child(outline);
        } else {
            let display = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("HTML defaults", "HTML 默认显示"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-dark-mode",
                            locale::t("Dark mode", "深色模式"),
                            options.dark_mode,
                            true,
                            |o| o.dark_mode = !o.dark_mode,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-show-pads",
                            locale::t("Show footprint pads", "显示封装焊盘"),
                            options.show_pads,
                            true,
                            |o| o.show_pads = !o.show_pads,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-show-fabrication",
                            locale::t("Show fabrication layer", "显示制造层"),
                            options.show_fabrication,
                            true,
                            |o| o.show_fabrication = !o.show_fabrication,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-show-silkscreen",
                            locale::t("Show silkscreen", "显示丝印"),
                            options.show_silkscreen,
                            true,
                            |o| o.show_silkscreen = !o.show_silkscreen,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-highlight-pin1",
                            locale::t("Highlight first pin", "高亮第 1 个引脚"),
                            options.highlight_pin1,
                            true,
                            |o| o.highlight_pin1 = !o.highlight_pin1,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-redraw-on-drag",
                            locale::t("Continuous redraw on drag", "拖动时连续重绘"),
                            options.redraw_on_drag,
                            true,
                            |o| o.redraw_on_drag = !o.redraw_on_drag,
                            cx,
                        )),
                )
                .child(group_hint(
                    "“Continuous redraw on drag” redraws the board while you pan it. With it off, the board is redrawn only when you release the mouse button — lighter on CPU, but the view stands still while dragging.",
                    "「拖动时连续重绘」控制平移板图时是否实时重绘：开启后拖动过程中板图跟着鼠标平滑移动；关闭后拖动时画面不动，松开鼠标才重绘，可减少大板图的 CPU 占用。",
                ));

            let rotation = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .w_full()
                .child(
                    div()
                        .w(px(180.0))
                        .flex_shrink_0()
                        .text_size(px(18.0))
                        .text_color(theme::muted())
                        .child(locale::t("Board rotation", "板旋转角度")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.0))
                        .child(Slider::new(&rotation_slider)),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .w(px(54.0))
                        .text_size(px(18.0))
                        .child(format!("{}°", options.board_rotation)),
                );

            let checkbox_names = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("Checkboxes", "BOM 复选框"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .w_full()
                        .child(
                            div()
                                .w(px(180.0))
                                .flex_shrink_0()
                                .text_size(px(18.0))
                                .text_color(theme::muted())
                                .child(locale::t("Column names:", "列名称:")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(components::form_input(&checkboxes_input)),
                        ),
                )
                .child(group_hint(
                    "Comma-separated names of the BOM check-off columns, e.g. Sourced,Placed. Each name becomes a checkbox column in the HTML BOM.",
                    "用英文逗号分隔的 BOM 勾选列名称，例如 Sourced,Placed；每个名称会成为 HTML BOM 里的一列复选框。",
                ));

            let bom_view = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("BOM view", "BOM 布局"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(self.wave_option_choice(
                            "wave-bom-only",
                            locale::t("BOM only", "仅 BOM"),
                            options.bom_view == "bom-only",
                            |o| o.bom_view = "bom-only".to_string(),
                            cx,
                        ))
                        .child(self.wave_option_choice(
                            "wave-bom-left-right",
                            locale::t("BOM left, drawings right", "BOM 在左，图纸在右"),
                            options.bom_view == "left-right",
                            |o| o.bom_view = "left-right".to_string(),
                            cx,
                        ))
                        .child(self.wave_option_choice(
                            "wave-bom-top-bottom",
                            locale::t("BOM top, drawings bottom", "BOM 在上，图纸在下"),
                            options.bom_view == "top-bottom",
                            |o| o.bom_view = "top-bottom".to_string(),
                            cx,
                        )),
                );

            let layer_view = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("Layer view", "层视图"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(self.wave_option_choice(
                            "wave-layer-front-only",
                            locale::t("Front only", "仅顶层"),
                            options.layer_view == "F",
                            |o| o.layer_view = "F".to_string(),
                            cx,
                        ))
                        .child(self.wave_option_choice(
                            "wave-layer-front-back",
                            locale::t("Front and Back", "顶层和底层"),
                            options.layer_view == "FB",
                            |o| o.layer_view = "FB".to_string(),
                            cx,
                        ))
                        .child(self.wave_option_choice(
                            "wave-layer-back-only",
                            locale::t("Back only", "仅底层"),
                            options.layer_view == "B",
                            |o| o.layer_view = "B".to_string(),
                            cx,
                        )),
                );

            let other = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(group_title("Other", "其他"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.0))
                        .child(self.wave_option_checkbox(
                            "wave-open-browser",
                            locale::t("Open browser after generating", "生成后自动打开浏览器"),
                            options.open_browser,
                            true,
                            |o| o.open_browser = !o.open_browser,
                            cx,
                        ))
                        .child(self.wave_option_checkbox(
                            "wave-open-explorer",
                            locale::t(
                                "Open explorer after generating",
                                "生成后自动打开所在文件夹",
                            ),
                            options.open_explorer,
                            true,
                            |o| o.open_explorer = !o.open_explorer,
                            cx,
                        )),
                )
                .child(group_hint(
                    "The map is still interactive after it is generated: these values only set its initial display defaults, and the page's own menus can change them later. Regenerating writes these defaults again.",
                    "生成的焊接图仍可交互：这里的值只是 HTML 的初始显示默认值，页面菜单里之后仍可更改；重新生成时会再次按这里的设置写入。",
                ));

            settings_body = settings_body
                .child(display)
                .child(rotation)
                .child(checkbox_names)
                .child(bom_view)
                .child(layer_view)
                .child(other);
        }
        let settings_panel = components::section(settings_body);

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
            .child(input_panel)
            .child(settings_panel);
        page.into_any_element()
    }
}
