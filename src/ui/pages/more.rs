//! Settings panels: appearance (theme, language, keep-on-top) on the left, and
//! about & updates (version, GitHub star, donation QR) on the right.
//!
//! The donation QR lives inside the About panel itself, right under its
//! toggle, so turning it on shows the code where the pointer already is
//! instead of at the bottom of a long page.

use gpui::*;

use crate::ui::app::{SeexUi, version_is_newer};
use crate::ui::locale::{self, Lang};
use crate::ui::{components, theme};

const BODY: f32 = 20.0;
const SMALL: f32 = 14.0;
const DONATION_HEIGHT: f32 = 340.0;

/// The repository users are sent to for the Star button.
pub const REPO_URL: &str = "https://github.com/kurveno/seex";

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

    /// About & updates: version check, the GitHub star button and the donation
    /// QR right under its toggle.
    pub(crate) fn about_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let update = self
            .update_state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default();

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
                    })
                    .child(components::button(
                        "auto-update",
                        locale::t("Auto update", "自动更新"),
                        true,
                        cx.listener(|this, _event: &ClickEvent, _window, cx| {
                            this.start_auto_update();
                            cx.notify();
                        }),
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

        // Donation QR: the toggle and the code live together, so switching it
        // on shows the code right where the user is looking.
        body = body.child(components::hint(
            components::selectable(
                "toggle-donate",
                locale::t("Show donation QR code", "显示赞助二维码"),
                self.show_donate,
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.show_donate = !this.show_donate;
                    this.mark_config_dirty();
                    cx.notify();
                }),
            ),
            locale::t(
                "Show or hide the donation QR code right here",
                "在这里显示或隐藏赞助二维码",
            ),
            crate::ui::app::HintArea::StatusBar,
            cx,
        ));
        if self.show_donate {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .w_full()
                    .gap(px(6.0))
                    .child(
                        img(self.donation_code.clone())
                            .h(px(DONATION_HEIGHT))
                            .w(px(DONATION_HEIGHT * self.donation_aspect)),
                    )
                    .child(
                        div()
                            .text_size(px(SMALL))
                            .text_color(theme::muted())
                            .child(locale::t("Scan to support seex", "扫码支持 seex")),
                    ),
            );
        }

        components::section_fill(body).into_any_element()
    }
}
