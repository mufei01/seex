//! Settings panels: appearance (theme, language) on the left, and about,
//! updates and the two author links on the right.

use gpui::*;

use crate::ui::app::{SeexUi, version_is_newer};
use crate::ui::locale::{self, Lang};
use crate::ui::{components, theme};
use crate::update::UpdateSource;

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;
/// The original seex author's project.
pub const ORIGINAL_AUTHOR_URL: &str = "https://github.com/kurveno/seex";
/// This fork/version's author, 沐飞.
pub const CURRENT_AUTHOR_URL: &str = "https://github.com/mufei01/seex";

/// The six comic themes, from the collage art the skin is drawn from.
const PRESETS: [(&str, &str, &str); 6] = theme::PRESETS;

fn row_label(label: impl Into<SharedString>) -> Div {
    div()
        .w(px(84.0))
        .h(px(40.0))
        .flex()
        .items_center()
        .flex_shrink_0()
        .text_size(px(BODY))
        .text_color(theme::muted())
        .child(label.into())
}

impl SeexUi {
    /// Appearance: the six themes, the interface language and keep-on-top.
    pub(crate) fn preferences_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut grid = div().flex().flex_col().w_full().gap(px(10.0));
        for row in PRESETS.chunks(3) {
            let mut line = div().flex().flex_row().w_full().gap(px(10.0));
            for (id, en, zh) in row {
                let id = *id;
                line = line.child(components::theme_button(
                    format!("theme-{id}"),
                    locale::t(en, zh),
                    self.theme_preset == id,
                    cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.theme_preset = id.to_string();
                        crate::ui::theme::set_theme_index(crate::ui::theme::theme_index(id));
                        crate::ui::comic::apply_kit(cx);
                        this.mark_config_dirty();
                        cx.notify();
                    }),
                ));
            }
            grid = grid.child(line);
        }

        let current = locale::lang();
        components::section(
            div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(10.0))
                .child(components::panel_title(locale::t("Appearance", "外观")))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .w_full()
                        .gap(px(12.0))
                        .child(row_label(locale::t("Theme:", "主题:")))
                        .child(div().flex_1().child(grid)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .gap(px(10.0))
                        .child(row_label(locale::t("Language:", "语言:")))
                        .child(components::selectable(
                            "lang-en",
                            "English",
                            current == Lang::En,
                            cx.listener(move |this, _event: &ClickEvent, window, cx| {
                                locale::set_lang(Lang::En);
                                this.refresh_placeholders(window, cx);
                                this.mark_config_dirty();
                                cx.notify();
                            }),
                        ))
                        .child(components::selectable(
                            "lang-zh",
                            "中文",
                            current == Lang::Zh,
                            cx.listener(move |this, _event: &ClickEvent, window, cx| {
                                locale::set_lang(Lang::Zh);
                                this.refresh_placeholders(window, cx);
                                this.mark_config_dirty();
                                cx.notify();
                            }),
                        )),
                ),
        )
        .into_any_element()
    }

    /// About & updates: version check and links to the original author and the
    /// author of this modified version.
    pub(crate) fn about_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let update = self
            .update_state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();
        let source = self.update_source;

        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(10.0))
            .child(components::panel_title(locale::t(
                "About & updates",
                "关于与更新",
            )))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .w_full()
                    .gap(px(12.0))
                    .text_size(px(BODY))
                    .text_color(theme::text_color())
                    .child(format!(
                        "{}: {}",
                        locale::t("Version", "当前版本"),
                        env!("CARGO_PKG_VERSION")
                    ))
                    .child(if update.checking {
                        div()
                            .text_size(px(BODY))
                            .text_color(theme::muted())
                            .child(locale::t("Checking...", "检查中..."))
                            .into_any_element()
                    } else {
                        components::button(
                            "check-updates",
                            locale::t("Check for updates", "检查更新"),
                            true,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.start_update_check();
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    }),
            );
        // Update source: the original GitHub URLs or the GitHub proxy
        // mirror. The choice applies to both the release check and the
        // asset download, and is saved in the config.
        body = body
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .w_full()
                        .gap(px(10.0))
                        .text_size(px(BODY))
                        .text_color(theme::text_color())
                        .child(
                            div()
                                .text_color(theme::muted())
                                .child(locale::t("Update source:", "更新源:")),
                        )
                        .child(components::selectable(
                            "update-source-github",
                            locale::t("Original URL", "原网址"),
                            source == UpdateSource::GitHub,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.set_update_source(UpdateSource::GitHub, cx);
                            }),
                        ))
                        .child(components::selectable(
                            "update-source-mirror",
                            locale::t("Mirror (gh-proxy.com)", "镜像源 (gh-proxy.com)"),
                            source == UpdateSource::Mirror,
                            cx.listener(|this, _event: &ClickEvent, _window, cx| {
                                this.set_update_source(UpdateSource::Mirror, cx);
                            }),
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .text_size(px(SMALL))
                        .text_color(theme::muted())
                        .child(locale::t(
                            "The original URL checks and downloads from GitHub; the mirror goes through gh-proxy.com. Switching sources checks again immediately. Updates are checked automatically on every start-up (and every 6 hours); the manual Check for updates button stays available.",
                            "原网址直接从 GitHub 检查并下载更新；镜像源通过 gh-proxy.com 访问。切换后会立即重新检查。每次启动软件都会自动检查更新（之后每 6 小时一次），也可随时点击「检查更新」。",
                        )),
                );

        if let Some(error) = update.error {
            body = body.child(
                div()
                    .text_size(px(BODY))
                    .text_color(theme::danger())
                    .child(error),
            );
        } else if let Some(latest) = update.latest_version {
            if version_is_newer(&latest, env!("CARGO_PKG_VERSION")) {
                let mut line = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(12.0))
                    .text_size(px(BODY))
                    .text_color(theme::success())
                    .child(format!(
                        "{}: {}",
                        locale::t("Update available", "发现新版本"),
                        latest
                    ));
                if update.updating {
                    line = line.child(
                        div()
                            .text_color(theme::muted())
                            .child(locale::t("Updating...", "正在更新...")),
                    );
                } else {
                    line = line.child(components::button(
                        "install-update",
                        locale::t("Update now", "立即更新"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_update_install();
                            cx.notify();
                        }),
                    ));
                }
                if let Some(url) = update.release_url {
                    line = line.child(
                        div()
                            .id("release-page")
                            .cursor_pointer()
                            .text_color(theme::primary())
                            .underline()
                            .child(locale::t("Release page", "发布页面"))
                            .on_click(cx.listener(
                                move |_this, _event: &ClickEvent, _window, cx| {
                                    cx.open_url(&url);
                                },
                            )),
                    );
                }
                body = body.child(line);

                if update.updating {
                    let detail = match update.total {
                        Some(total) if total > 0 => format!(
                            "{} {}% ({:.1} / {:.1} MB)",
                            locale::t("Downloading", "正在下载"),
                            (update.downloaded * 100 / total).min(100),
                            update.downloaded as f64 / (1024.0 * 1024.0),
                            total as f64 / (1024.0 * 1024.0)
                        ),
                        _ => format!(
                            "{} {:.1} MB",
                            locale::t("Downloading", "正在下载"),
                            update.downloaded as f64 / (1024.0 * 1024.0)
                        ),
                    };
                    body = body.child(
                        div()
                            .text_size(px(BODY))
                            .text_color(theme::muted())
                            .child(detail),
                    );
                    if let Some(total) = update.total.filter(|total| *total > 0) {
                        let fraction = (update.downloaded as f32 / total as f32).clamp(0.0, 1.0);
                        body = body.child(
                            div()
                                .w_full()
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(theme::field_bg())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(fraction.max(0.02)))
                                        .bg(theme::primary()),
                                ),
                        );
                    }
                }
                if let Some(error) = update.install_error {
                    body = body.child(
                        div()
                            .text_size(px(BODY))
                            .text_color(theme::danger())
                            .child(error),
                    );
                }
            } else if update.checked {
                body = body.child(
                    div()
                        .text_size(px(BODY))
                        .text_color(theme::success())
                        .child(locale::t("You are up to date.", "当前已是最新版本。")),
                );
            }
        }

        body = body
            .child(
                div()
                    .w_full()
                    .text_size(px(SMALL))
                    .text_color(theme::muted())
                    .child(locale::t("Credits", "作者与致谢")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .w_full()
                    .gap(px(10.0))
                    .child(components::button(
                        "follow-original-author",
                        locale::t(
                            "Please follow original author kurveno",
                            "请关注原作者 kurveno",
                        ),
                        true,
                        cx.listener(|_this, _event: &ClickEvent, _window, cx| {
                            cx.open_url(ORIGINAL_AUTHOR_URL);
                        }),
                    ))
                    .child(components::button(
                        "follow-current-author",
                        locale::t("Project author: 沐飞", "本项目作者：沐飞"),
                        true,
                        cx.listener(|_this, _event: &ClickEvent, _window, cx| {
                            cx.open_url(CURRENT_AUTHOR_URL);
                        }),
                    )),
            );

        components::section_fill(body).into_any_element()
    }
}
