use egui::{RichText, Ui};

use tm_shell::{Action, AppState, OverlayState, ViewModel};

use crate::theme::Theme;

use super::helpers::tool_button_colored;

/// Ready Replies + agent-pending approve strip (Operate mode).
pub fn show_operate_strip(
    ui: &mut Ui,
    vm: &ViewModel,
    state: &mut AppState,
    theme: &Theme,
) -> Vec<Action> {
    let Some(banner) = vm.operate_banner.as_ref() else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if banner.ready_count > 0 {
            ui.label(
                RichText::new(format!(
                    "Ready {}/{}",
                    banner.ready_index + 1,
                    banner.ready_count
                ))
                .size(12.5)
                .strong()
                .color(theme.accent),
            );
            if !banner.ready_chat_title.is_empty() {
                ui.label(
                    RichText::new(&banner.ready_chat_title)
                        .size(12.0)
                        .color(theme.text),
                );
            }
            if tool_button_colored(ui, "Use", theme.accent, theme, false).clicked() {
                actions.push(Action::SendReadyReply);
            }
            if tool_button_colored(ui, "Discard", theme.muted, theme, false).clicked() {
                actions.push(Action::DiscardReadyReply);
            }
        }
        if banner.agent_pending_count > 0 {
            ui.label(RichText::new("·").color(theme.muted));
            ui.label(
                RichText::new(format!("Agent {}", banner.agent_pending_count))
                    .size(12.5)
                    .strong()
                    .color(theme.warn),
            );
            if let Some(ref p) = banner.agent_preview {
                ui.label(
                    RichText::new(format!("{}: {}", p.chat_label, p.preview))
                        .size(11.5)
                        .color(theme.muted),
                );
                if tool_button_colored(ui, "Approve", theme.ok, theme, false).clicked() {
                    actions.push(Action::ApproveAgentPending(p.client_id.clone()));
                }
                if tool_button_colored(ui, "Reject", theme.err, theme, false).clicked() {
                    actions.push(Action::RejectAgentPending(p.client_id.clone()));
                }
            }
            if ui
                .button(RichText::new("Review all…").size(11.0).color(theme.accent))
                .clicked()
            {
                state.overlay = Some(OverlayState::AgentPending { selected: 0 });
            }
        }
    });
    actions
}
