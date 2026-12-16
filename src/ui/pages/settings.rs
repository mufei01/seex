//! The Settings page: appearance, language, fonts, updates and the donation QR,
//! gathered in one place now that collecting and exporting have their own tabs.

use gpui::*;
use gpui_component::scroll::ScrollableElement;

use crate::ui::app::SeexUi;

impl SeexUi {
    pub(crate) fn settings_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Both columns get the same minimum height — the space the central
        // area gives a page — so the bottom edge of the left panels lines up
        // with the bottom edge of the About panel. Their last panels stretch to
        // fill it, and if either column grows (font picker open) both grow.
        let available = (window.viewport_size().height.as_f32() - 210.0).max(420.0);
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(available))
            .gap(px(10.0))
            .child(self.preferences_panel(cx))
            .child(self.fonts_panel(window, cx));
        let right = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(available))
            .gap(px(10.0))
            .child(self.about_panel(cx));

        div()
            .id("settings-scroll")
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .pr(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .gap(px(18.0))
                    .child(left)
                    .child(right),
            )
            .into_any_element()
    }
}
