//! What Duplex talks to: the relay and the agent.

use super::*;

impl View {
    pub(super) fn connections_settings_content(&self, ui: &SettingsUi) -> Div {
        let status = if self.changes.relay_url().is_empty() {
            state(text::disabled(), "Not set", text::muted())
        } else if self.changes.relay_connected() {
            state(semantic::success(), "Connected", text::muted())
        } else {
            state(semantic::warning(), "Disconnected", semantic::warning())
        };
        let agent = section("Agent", div()).children(rows([
            input_setting("Endpoint", &ui.agent_base_url),
            input_setting("Model", &ui.agent_model),
            input_setting("API key", &ui.agent_api_key),
            input_setting("Context window (tokens)", &ui.agent_context_tokens),
        ]));

        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(section("Relay", status).child(input_setting("URL", &ui.relay)))
            .child(agent)
    }
}

fn input_setting(label: &'static str, input: &Entity<InputState>) -> Div {
    setting(label, Input::new(input).rounded(radius::BUTTON))
}
