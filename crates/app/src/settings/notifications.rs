//! What to be told about, and where.

use super::*;
use crate::notifications::ALL_NOTIFICATION_KINDS;

impl View {
    pub(super) fn notifications_settings_content(&self, cx: &Context<Self>) -> Div {
        let n = &self.app_settings.notifications;
        let is_off = n.is_off();

        let delivery = [
            switch_row(
                "In-app",
                false,
                switch("notif-global-in-app", n.in_app).on_click(cx.listener(
                    |v, checked: &bool, _, cx| {
                        v.app_settings.notifications.in_app = *checked;
                        v.save_switches(cx);
                    },
                )),
            ),
            switch_row(
                "System",
                false,
                switch("notif-global-system", n.system).on_click(cx.listener(
                    |v, checked: &bool, _, cx| {
                        v.app_settings.notifications.system = *checked;
                        v.save_switches(cx);
                    },
                )),
            ),
        ];
        let kinds = ALL_NOTIFICATION_KINDS.iter().map(|&kind| {
            switch_row(
                kind.label(),
                is_off,
                switch(kind.id(), n.is_enabled(kind))
                    .disabled(is_off)
                    .on_click(cx.listener(move |v, _: &bool, _, cx| {
                        v.app_settings.notifications.toggle(kind);
                        v.save_switches(cx);
                    })),
            )
        });

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(section("Delivery", div()).children(rows(delivery)))
            .child(section("Types", div()).children(rows(kinds)))
    }
}
