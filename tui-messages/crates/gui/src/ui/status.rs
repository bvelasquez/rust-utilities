use egui::{RichText, Ui};

use tm_shell::{ConnectionStatus, ViewModel};

use crate::theme::Theme;

pub fn show_status(ui: &mut Ui, vm: &ViewModel, theme: &Theme) {
    let size = ui.available_size();
    let wide = size.x >= 900.0;
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_max_width(size.x);
            ui.spacing_mut().item_spacing.x = 10.0;
            let (label, color) = connection_label(&vm.connection, vm.now_ms, theme);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, color);
            ui.label(RichText::new(label).size(12.5).color(theme.text).strong());
            if let Some(noise) = vm.noise_filter_label.as_deref() {
                ui.label(RichText::new(noise).size(11.0).color(theme.muted));
            }
            if vm.ai_configured {
                let ai = if vm.ai_strip.is_some() {
                    "AI on"
                } else {
                    "AI off"
                };
                ui.label(RichText::new(ai).size(11.0).color(theme.accent));
            }
            if let Some(banner) = vm.operate_banner.as_ref() {
                if banner.ready_count > 0 {
                    ui.label(
                        RichText::new(format!("Ready {}", banner.ready_count))
                            .size(11.0)
                            .color(theme.accent),
                    );
                }
                if banner.agent_pending_count > 0 {
                    ui.label(
                        RichText::new(format!("Agent {}", banner.agent_pending_count))
                            .size(11.0)
                            .color(theme.warn),
                    );
                }
            }
            if let Some(toast) = vm.toast.as_deref() {
                ui.label(RichText::new(toast).size(12.5).color(theme.warn).strong());
            }
            if wide {
                ui.label(RichText::new("·").size(11.0).color(theme.muted));
                ui.label(
                    RichText::new(
                        "j/k · Enter send · Ctrl+F search · a AI · e Feel · People/n · ? help",
                    )
                    .size(11.0)
                    .color(theme.muted),
                );
            }
        },
    );
}

fn connection_label(
    status: &ConnectionStatus,
    now_ms: i64,
    theme: &Theme,
) -> (String, egui::Color32) {
    match status {
        ConnectionStatus::Connecting => ("Connecting…".into(), theme.muted),
        ConnectionStatus::Online { last_sync_ms } => {
            let age = sync_age(*last_sync_ms, now_ms);
            let text = if age.is_empty() {
                "Online".into()
            } else {
                format!("Online · {age}")
            };
            (text, theme.ok)
        }
        ConnectionStatus::Reconnecting {
            attempt,
            retry_in_secs,
            error,
        } => {
            let mut text = format!("Reconnecting #{attempt}");
            if *retry_in_secs > 0 {
                text.push_str(&format!(" in {retry_in_secs}s"));
            }
            if let Some(err) = error {
                text.push_str(": ");
                text.push_str(err);
            }
            (text, theme.warn)
        }
        ConnectionStatus::Offline { error } => (format!("Offline — {error}"), theme.err),
        ConnectionStatus::Degraded { error } => (format!("Cache stale — {error}"), theme.warn),
    }
}

fn sync_age(last_sync_ms: i64, now_ms: i64) -> String {
    if now_ms <= 0 || last_sync_ms <= 0 || last_sync_ms > now_ms {
        return String::new();
    }
    let secs = (now_ms - last_sync_ms) / 1000;
    match secs {
        0..=4 => String::new(),
        5..=59 => format!("synced {secs}s ago"),
        60..=3_599 => format!("synced {}m ago", secs / 60),
        _ => format!("synced {}h ago", secs / 3600),
    }
}
