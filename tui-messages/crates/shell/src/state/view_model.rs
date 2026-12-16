use tm_client::SyncStatus;
use tm_proto::model::{DeliveryState, MessageKind};
use tm_proto::{Chat, Message};

use super::app_state::{AppState, OverlayState};
use super::overlay::{new_message_suggestions, quick_switcher_results};
use super::snapshot::DataSnapshot;
use crate::viewmodel::{
    AgentPendingBannerView, AgentPendingRowView, AgentPendingView, AiStripView, Bubble,
    AiCoachTurnView, AiCoachView, BubbleStatus, ChatRow, ComposerView, ConnectionStatus,
    ContextNotesView, DossierView, DraftReviewView, FactRow,
    FactsView, NeedsYouChip, NeedsYouListStatus, NeedsYouRow, NeedsYouView, NewMessageView,
    OperateBannerView, Overlay, ReactionChip, ReminderRow, RemindersView, ReplyPreview,
    SavedMessageRow, SavedMessagesView, SpamRow, SpamView, ThreadItem, ThreadView, TodoRow,
    TodosView, ToneView, ViewModel,
};

/// Bubble `key` for the currently selected thread message, if any.
pub fn selected_bubble_key(state: &AppState, data: &DataSnapshot) -> Option<String> {
    let open = state.open_chat_guid.as_ref()?;
    let chat = data.chats.iter().find(|c| &c.guid == open)?;
    let thread = build_thread(
        chat,
        &data.open_messages,
        &data.pending,
        state.scroll_from_bottom,
        state.thread_sel_from_bottom,
        data.has_older,
        data.loading_older,
        0,
        state.noise_filter,
        &state.message_saves,
    );
    let idx = thread.selected_item_index?;
    match thread.items.get(idx)? {
        ThreadItem::Bubble(b) => Some(b.key.clone()),
        _ => None,
    }
}

pub fn build_view_model(
    state: &AppState,
    data: &DataSnapshot,
    now_ms: i64,
    utc_offset_secs: i32,
    unicode: bool,
) -> ViewModel {
    build_view_model_with_ai(state, data, now_ms, utc_offset_secs, unicode, None, false)
}

/// Build the frame view model, optionally attaching AI strip / credential state.
pub fn build_view_model_with_ai(
    state: &AppState,
    data: &DataSnapshot,
    now_ms: i64,
    utc_offset_secs: i32,
    unicode: bool,
    ai_setup_hint: Option<String>,
    ai_configured: bool,
) -> ViewModel {
    let inbox_for_needs: Vec<_> = data
        .chats
        .iter()
        .filter(|chat| !super::marks::is_marked(chat, &data.marks))
        .cloned()
        .collect();
    let needs_index = super::needs_you::index_needs_you(
        &inbox_for_needs,
        &state.noise_guids,
        now_ms,
        |_| Vec::new(),
        &state.needs_you,
        false,
    );

    let mut chats: Vec<ChatRow> = data
        .chats
        .iter()
        .filter(|c| {
            super::noise::chat_passes_filters(
                c,
                &state.chat_filter,
                state.noise_filter,
                &state.noise_guids,
            ) && !super::marks::is_marked(c, &data.marks)
        })
        .map(|c| {
            let unread = state.effective_unread(&c.guid, c.last_activity_ms, c.unread_count);
            let needs_you = needs_index.by_guid.get(&c.guid).map(|kind| {
                let age = needs_index
                    .visible
                    .iter()
                    .find(|i| i.chat_guid == c.guid)
                    .map(|i| i.age_label.clone())
                    .unwrap_or_default();
                NeedsYouListStatus {
                    kind_label: kind.label().to_string(),
                    glyph: kind.list_glyph().unwrap_or("").to_string(),
                    age_label: age,
                }
            });
            chat_row(
                c,
                state.is_favorite(&c.guid),
                state.is_noise_marked(&c.guid),
                unread,
                needs_you,
            )
        })
        .collect();
    sort_chats_favorites_first(&mut chats);
    let favorite_count = chats.iter().filter(|c| c.favorited).count();

    let selected_chat = state
        .selected_chat_guid
        .as_ref()
        .and_then(|g| chats.iter().position(|r| r.guid == *g))
        .or(if chats.is_empty() {
            None
        } else {
            Some(state.list_cursor.min(chats.len().saturating_sub(1)))
        });

    let mut thread = state.open_chat_guid.as_ref().and_then(|guid| {
        let chat = data.chats.iter().find(|c| &c.guid == guid)?;
        Some(build_thread(
            chat,
            &data.open_messages,
            &data.pending,
            state.scroll_from_bottom,
            state.thread_sel_from_bottom,
            data.has_older,
            data.loading_older,
            utc_offset_secs,
            state.noise_filter,
            &state.message_saves,
        ))
    });
    if let Some(ref mut t) = thread {
        apply_image_thumbs(t, &state.images);
    }

    let composer = ComposerView {
        text: state.composer_text.clone(),
        cursor: state.composer_cursor,
        placeholder: composer_placeholder(data, state),
        enabled: state.open_chat_guid.is_some() || state.draft_to.is_some(),
        reply_banner: state.reply_target.as_ref().map(|t| ReplyPreview {
            parent_guid: t.message_guid.clone(),
            author_label: t.author_label.clone(),
            snippet: t.snippet.clone(),
        }),
    };

    let overlay = build_overlay(state, data, now_ms);

    let toast = state.toast.as_ref().and_then(
        |(m, exp)| {
            if now_ms < *exp {
                Some(m.clone())
            } else {
                None
            }
        },
    );

    let operate_banner = build_operate_banner(state, &data.chats);

    let ai_strip = if state.ai.strip_visible && state.open_chat_guid.is_some() {
        let pace_alert = if data.open_messages.is_empty() {
            None
        } else {
            Some(crate::ai::compute_thread_pace(&data.open_messages, now_ms).alert)
        };
        Some(AiStripView {
            loading: state.ai.loading,
            mode_label: state.ai.strip_mode.label().to_string(),
            summary: state.ai.display_summary().to_string(),
            suggested_replies: state.ai.display_replies().to_vec(),
            error: state.ai.error.clone(),
            setup_hint: ai_setup_hint,
            summary_scroll: state.ai.summary_scroll,
            pace_alert,
        })
    } else {
        None
    };

    ViewModel {
        connection: map_connection(&data.status),
        chats,
        selected_chat,
        thread,
        composer,
        noise_filter_label: state.noise_filter.status_label().map(str::to_owned),
        focus: state.focus,
        overlay,
        now_ms,
        toast,
        unicode,
        favorite_count,
        ai_strip,
        ai_configured,
        operate_banner,
        spam_count: super::marks::spam_contacts(&data.chats, &data.marks).len(),
    }
}

fn build_operate_banner(state: &AppState, chats: &[tm_proto::Chat]) -> Option<OperateBannerView> {
    let ready_count = state.ready_replies.len();
    let agent_pending_count = state.agent_pending.len();
    if ready_count == 0 && agent_pending_count == 0 {
        return None;
    }
    let ready_index = if ready_count == 0 {
        0
    } else {
        state.ready_reply_cursor.min(ready_count - 1)
    };
    let ready_chat_title = state
        .ready_replies
        .get(ready_index)
        .map(|r| r.chat_title.clone())
        .unwrap_or_default();
    let agent_preview = state.agent_pending.first().map(|e| AgentPendingBannerView {
        client_id: e.client_id.clone(),
        chat_label: agent_chat_label(e, chats),
        preview: truncate_preview(&e.text, 72),
    });
    Some(OperateBannerView {
        ready_count,
        ready_index,
        ready_chat_title,
        agent_pending_count,
        agent_preview,
    })
}

fn agent_chat_label(
    entry: &super::agent_pending::AgentPendingEntry,
    chats: &[tm_proto::Chat],
) -> String {
    if let Some(ref g) = entry.chat_guid {
        if let Some(c) = chats.iter().find(|c| &c.guid == g) {
            return c.name.clone();
        }
    }
    entry.to.clone().unwrap_or_else(|| "Conversation".into())
}

fn truncate_preview(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or(text).trim();
    if line.chars().count() <= max {
        return line.to_string();
    }
    format!(
        "{}…",
        line.chars().take(max.saturating_sub(1)).collect::<String>()
    )
}

/// Favorites first (by activity), then the rest by activity DESC.
pub fn sort_chats_favorites_first(chats: &mut [ChatRow]) {
    chats.sort_by(|a, b| match (a.favorited, b.favorited) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => b.last_activity_ms.cmp(&a.last_activity_ms),
    });
}

fn map_connection(st: &SyncStatus) -> ConnectionStatus {
    match st {
        SyncStatus::Connecting => ConnectionStatus::Connecting,
        SyncStatus::Online { last_sync_ms } => ConnectionStatus::Online {
            last_sync_ms: *last_sync_ms,
        },
        SyncStatus::Reconnecting {
            attempt,
            retry_in_secs,
            error,
        } => ConnectionStatus::Reconnecting {
            attempt: *attempt,
            retry_in_secs: *retry_in_secs,
            error: error.clone(),
        },
        SyncStatus::Offline { error } => ConnectionStatus::Offline {
            error: error.clone(),
        },
        // Local apply failed; the engine retries after backoff, so show it as a
        // reconnect with the (body-free) error text.
        SyncStatus::Degraded { error } => ConnectionStatus::Reconnecting {
            attempt: 1,
            retry_in_secs: 0,
            error: Some(error.clone()),
        },
    }
}

fn chat_row(
    c: &Chat,
    favorited: bool,
    noise_marked: bool,
    unread: u32,
    needs_you: Option<NeedsYouListStatus>,
) -> ChatRow {
    let preview_from_me = c.last_message.as_ref().is_some_and(|p| p.is_from_me);
    let preview = c
        .last_message
        .as_ref()
        .map(|p| p.text.clone())
        .unwrap_or_default();
    ChatRow {
        guid: c.guid.clone(),
        title: c.name.clone(),
        preview,
        preview_from_me,
        last_activity_ms: c.last_activity_ms,
        unread,
        is_group: matches!(c.kind, tm_proto::model::ChatKind::Group),
        favorited,
        noise_marked,
        needs_you,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_thread(
    chat: &Chat,
    messages: &[Message],
    pending: &[tm_client::PendingMessage],
    scroll: usize,
    sel_from_bottom: usize,
    has_older: bool,
    loading_older: bool,
    utc_offset_secs: i32,
    noise_filter: tm_client::NoiseFilterMode,
    saves: &[super::message_saves::SaveRecord],
) -> ThreadView {
    let chat_saves: Vec<_> = super::message_saves::saves_for_chat(saves, &chat.guid);
    let mut pinned_strip: Vec<crate::viewmodel::PinnedStripItem> = chat_saves
        .iter()
        .filter(|s| s.pinned_in_chat)
        .map(|s| crate::viewmodel::PinnedStripItem {
            message_guid: s.message_guid.clone(),
            snippet: s.snippet.clone(),
        })
        .collect();
    pinned_strip.sort_by(|a, b| {
        let am = chat_saves
            .iter()
            .find(|s| s.message_guid == a.message_guid)
            .map(|s| s.saved_ms)
            .unwrap_or(0);
        let bm = chat_saves
            .iter()
            .find(|s| s.message_guid == b.message_guid)
            .map(|s| s.saved_ms)
            .unwrap_or(0);
        bm.cmp(&am)
    });
    let confirmed_client_ids: std::collections::HashSet<_> = messages
        .iter()
        .filter_map(|m| m.client_id.as_ref())
        .collect();

    let by_guid: std::collections::HashMap<&str, &Message> = messages
        .iter()
        .map(|m| (m.guid.as_str(), m))
        .collect();

    let mut items = Vec::new();
    let mut last_day: Option<i64> = None;
    let mut last_incoming_sender: Option<String> = None;

    for msg in messages {
        append_day_separator(&mut items, msg.sent_ms, utc_offset_secs, &mut last_day);
        if msg.kind == MessageKind::System {
            items.push(ThreadItem::System {
                text: msg.display_text(),
            });
            last_incoming_sender = None;
            continue;
        }
        let sender_label = if !msg.is_from_me && chat.is_group() {
            let label = msg
                .sender
                .as_ref()
                .map(|p| p.label().to_string())
                .unwrap_or_else(|| "Unknown".into());
            let show = last_incoming_sender.as_deref() != Some(label.as_str());
            last_incoming_sender = Some(label.clone());
            if show {
                Some(label)
            } else {
                None
            }
        } else {
            last_incoming_sender = None;
            None
        };

        // Message-level noise filter: skip messages whose body is just a code
        // (pure digits, short alphanumeric token) when the noise filter is Hide.
        if noise_filter == tm_client::NoiseFilterMode::Hide
            && super::noise::is_code_only_body(&msg.text)
        {
            last_incoming_sender = None;
            continue;
        }

        let key = msg.client_id.clone().unwrap_or_else(|| msg.guid.clone());
        items.push(ThreadItem::Bubble(bubble_from_message(
            msg,
            sender_label,
            key,
            &by_guid,
            saves,
        )));
    }

    for p in pending {
        if confirmed_client_ids.contains(&p.client_id) {
            continue;
        }
        append_day_separator(&mut items, p.created_ms, utc_offset_secs, &mut last_day);
        items.push(ThreadItem::Bubble(Bubble {
            key: p.client_id.clone(),
            is_from_me: true,
            sender_label: None,
            text: p.text.clone(),
            sent_ms: p.created_ms,
            status: pending_status(p),
            edited: false,
            retracted: false,
            reactions: vec![],
            attachment_ids: vec![],
            attachment_label: None,
            attachment_mime: None,
            attachment_name: None,
            attachment_is_image: false,
            image_thumb: None,
            image_loading: false,
            image_pixel_slot: false,
            reply_to_guid: None,
            reply_preview: None,
            saved: false,
            pinned_in_chat: false,
        }));
    }

    let bubble_indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| matches!(it, ThreadItem::Bubble(_)).then_some(i))
        .collect();
    let selected_item_index = if bubble_indices.is_empty() {
        None
    } else {
        let idx_from_end = sel_from_bottom.min(bubble_indices.len().saturating_sub(1));
        // bubble_indices is oldest→newest; from_bottom 0 = last entry.
        Some(bubble_indices[bubble_indices.len() - 1 - idx_from_end])
    };

    ThreadView {
        chat_guid: chat.guid.clone(),
        title: chat.name.clone(),
        subtitle: chat_subtitle(chat),
        is_group: matches!(chat.kind, tm_proto::model::ChatKind::Group),
        items,
        scroll_from_bottom: scroll,
        has_older,
        loading_older,
        selected_item_index,
        pinned_strip,
    }
}

fn chat_subtitle(chat: &Chat) -> String {
    if matches!(chat.kind, tm_proto::model::ChatKind::Group) {
        chat.participants
            .iter()
            .map(|p| p.label())
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        chat.participants
            .first()
            .map(|p| p.label().to_string())
            .unwrap_or_default()
    }
}

trait ChatExt {
    fn is_group(&self) -> bool;
}

impl ChatExt for Chat {
    fn is_group(&self) -> bool {
        matches!(self.kind, tm_proto::model::ChatKind::Group)
    }
}

fn append_day_separator(
    items: &mut Vec<ThreadItem>,
    sent_ms: i64,
    offset_secs: i32,
    last_day: &mut Option<i64>,
) {
    let day = local_day_bucket(sent_ms, offset_secs);
    if last_day.is_none_or(|d| d != day) {
        *last_day = Some(day);
        items.push(ThreadItem::DaySeparator { ms: sent_ms });
    }
}

fn local_day_bucket(sent_ms: i64, offset_secs: i32) -> i64 {
    let secs = sent_ms / 1000 + i64::from(offset_secs);
    secs / 86_400
}

fn bubble_from_message(
    msg: &Message,
    sender_label: Option<String>,
    key: String,
    by_guid: &std::collections::HashMap<&str, &Message>,
    saves: &[super::message_saves::SaveRecord],
) -> Bubble {
    let saved = super::message_saves::is_message_saved(saves, &msg.guid);
    let pinned_in_chat =
        saved && super::message_saves::pin_status(saves, &msg.guid);
    let attachment_label = attachment_display_label(msg);
    let attachment_mime = msg.attachments.first().and_then(|a| a.mime.clone());
    let attachment_name = msg.attachments.first().and_then(|a| a.name.clone());
    let attachment_is_image =
        crate::media::looks_like_image(attachment_mime.as_deref(), attachment_name.as_deref());
    let text = if msg.retracted {
        "[message unsent]".into()
    } else if msg.text.trim().is_empty() {
        attachment_label
            .clone()
            .unwrap_or_else(|| msg.display_text())
    } else {
        msg.display_text()
    };
    let status = if msg.is_from_me {
        delivery_status(msg.state)
    } else {
        BubbleStatus::None
    };
    Bubble {
        key,
        is_from_me: msg.is_from_me,
        sender_label,
        text,
        sent_ms: msg.sent_ms,
        status,
        edited: msg.edited_ms.is_some(),
        retracted: msg.retracted,
        reactions: aggregate_reactions(&msg.reactions),
        attachment_ids: msg.attachments.iter().map(|a| a.id.clone()).collect(),
        attachment_label,
        attachment_mime,
        attachment_name,
        attachment_is_image,
        image_thumb: None,
        image_loading: false,
        image_pixel_slot: false,
        reply_to_guid: msg.reply_to_guid.clone(),
        reply_preview: super::reply::reply_preview_for_message(msg, by_guid),
        saved,
        pinned_in_chat,
    }
}

fn attachment_display_label(msg: &Message) -> Option<String> {
    let a = msg.attachments.first()?;
    let name = a
        .name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let mime = a.mime.as_deref().unwrap_or("");
    if mime.starts_with("image/")
        || crate::media::looks_like_image(a.mime.as_deref(), a.name.as_deref())
    {
        Some(format!("[Image: {name}]"))
    } else {
        Some(format!("[File: {name}]"))
    }
}

fn apply_image_thumbs(thread: &mut ThreadView, images: &crate::media::ImageCache) {
    use crate::media::ThumbStatus;
    let selected = thread.selected_item_index;
    for (idx, item) in thread.items.iter_mut().enumerate() {
        let ThreadItem::Bubble(b) = item else {
            continue;
        };
        b.image_pixel_slot = false;
        if !b.attachment_is_image {
            continue;
        }
        let Some(id) = b.attachment_ids.first() else {
            continue;
        };
        match images.get(id) {
            Some(ThumbStatus::Ready(ready)) => {
                b.image_loading = false;
                // Only the selected image bubble gets a large preview.
                if selected == Some(idx) {
                    b.image_thumb = Some(ready.preview.clone());
                } else {
                    b.image_thumb = None;
                }
            }
            Some(ThumbStatus::Pending) => {
                b.image_loading = selected == Some(idx);
                b.image_thumb = None;
            }
            Some(ThumbStatus::Failed(_)) => {
                b.image_loading = false;
                b.image_thumb = None;
            }
            None => {
                b.image_thumb = None;
            }
        }
    }
}

/// Mark the selected image bubble as a pixel-protocol slot (Kitty/Sixel/iTerm).
/// Returns `(attachment_id, image)` when a ready selected image should bind graphics.
pub fn selected_image_for_graphics(
    thread: &mut ThreadView,
    images: &crate::media::ImageCache,
) -> Option<(String, std::sync::Arc<image::DynamicImage>)> {
    use crate::media::{placeholder_preview_slot, ThumbStatus};
    let idx = thread.selected_item_index?;
    let ThreadItem::Bubble(b) = thread.items.get_mut(idx)? else {
        return None;
    };
    if !b.attachment_is_image {
        return None;
    }
    let id = b.attachment_ids.first()?.clone();
    let ThumbStatus::Ready(ready) = images.get(&id)? else {
        return None;
    };
    // Reserve layout with a blank braille-sized slot; pixel protocol paints over it.
    b.image_thumb = Some(placeholder_preview_slot());
    b.image_pixel_slot = true;
    b.image_loading = false;
    Some((id, std::sync::Arc::clone(&ready.image)))
}

fn aggregate_reactions(reactions: &[tm_proto::Reaction]) -> Vec<ReactionChip> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, (String, u32)> = BTreeMap::new();
    for r in reactions {
        let glyph = reaction_glyph(&r.kind, r.emoji.as_deref());
        let key = if r.kind == "emoji" {
            format!("emoji:{}", r.emoji.as_deref().unwrap_or(""))
        } else {
            r.kind.clone()
        };
        let entry = map.entry(key).or_insert_with(|| (glyph, 0));
        entry.1 += 1;
    }
    map.into_iter()
        .map(|(kind, (glyph, count))| ReactionChip { kind, glyph, count })
        .collect()
}

fn reaction_glyph(kind: &str, emoji: Option<&str>) -> String {
    match kind {
        "love" => "❤️".into(),
        "like" => "👍".into(),
        "dislike" => "👎".into(),
        "laugh" => "😂".into(),
        "emphasis" => "‼️".into(),
        "question" => "❓".into(),
        "emoji" => emoji.unwrap_or("🙂").to_string(),
        other => other.to_string(),
    }
}

fn delivery_status(state: Option<DeliveryState>) -> BubbleStatus {
    match state {
        Some(DeliveryState::Sent) => BubbleStatus::Sent,
        Some(DeliveryState::Delivered) => BubbleStatus::Delivered,
        Some(DeliveryState::Read) => BubbleStatus::Read,
        Some(DeliveryState::Failed) => BubbleStatus::Failed {
            reason: "Send failed".into(),
        },
        None => BubbleStatus::None,
    }
}

fn pending_status(p: &tm_client::PendingMessage) -> BubbleStatus {
    match p.state.as_str() {
        "failed" => BubbleStatus::Failed {
            reason: p.error.clone().unwrap_or_else(|| "Send failed".into()),
        },
        "sending" | "pending" => BubbleStatus::Pending,
        _ => BubbleStatus::Pending,
    }
}

fn composer_placeholder(data: &DataSnapshot, state: &AppState) -> String {
    if let Some(ref h) = state.draft_to {
        return format!("Message {h}...");
    }
    if let Some(ref g) = state.open_chat_guid {
        if let Some(c) = data.chats.iter().find(|c| &c.guid == g) {
            return format!("Message {}...", c.name);
        }
    }
    "Message...".into()
}

fn build_overlay(state: &AppState, data: &DataSnapshot, now_ms: i64) -> Option<Overlay> {
    let _ = now_ms;
    match &state.overlay {
        Some(OverlayState::QuickSwitcher { query, selected }) => {
            let inbox = super::marks::inbox_chats(&data.chats, &data.marks);
            let mut view = quick_switcher_results(&inbox, query, 20);
            view.selected = (*selected).min(view.results.len().saturating_sub(1));
            Some(Overlay::QuickSwitcher(view))
        }
        Some(OverlayState::NewMessage { to_input, selected }) => {
            let suggestions = new_message_suggestions(&data.chats, to_input);
            let sel = (*selected).min(suggestions.len().saturating_sub(1));
            Some(Overlay::NewMessage(NewMessageView {
                to_input: to_input.clone(),
                suggestions,
                selected: sel,
                error: None,
            }))
        }
        Some(OverlayState::Help) => Some(Overlay::Help),
        Some(OverlayState::Facts { selected, filter }) => {
            let (chat_title, guid) = state
                .open_chat_guid
                .as_ref()
                .and_then(|g| {
                    data.chats
                        .iter()
                        .find(|c| &c.guid == g)
                        .map(|c| (c.name.clone(), g.clone()))
                })
                .unwrap_or_else(|| ("Conversation".into(), String::new()));
            let all: Vec<FactRow> = if guid.is_empty() {
                Vec::new()
            } else {
                crate::ai::load_facts(&guid)
                    .into_iter()
                    .map(|f| FactRow {
                        text: f.text,
                        category: f.category,
                    })
                    .collect()
            };
            let total = all.len();
            let facts: Vec<FactRow> = all
                .into_iter()
                .filter(|f| crate::ai::fact_matches_query(&f.text, f.category.as_deref(), filter))
                .collect();
            let sel = if facts.is_empty() {
                0
            } else {
                (*selected).min(facts.len().saturating_sub(1))
            };
            Some(Overlay::Facts(FactsView {
                chat_title,
                facts,
                selected: sel,
                filter: filter.clone(),
                total,
            }))
        }
        Some(OverlayState::Dossier {
            selected,
            draft,
            category,
            filter,
        }) => {
            let all: Vec<FactRow> = crate::ai::load_dossier()
                .into_iter()
                .map(|f| FactRow {
                    text: f.text,
                    category: match (f.category, f.source) {
                        (Some(c), crate::ai::DossierSource::Manual) => {
                            Some(format!("{c} · manual"))
                        }
                        (None, crate::ai::DossierSource::Manual) => Some("manual".into()),
                        (Some(c), _) => Some(c),
                        (None, _) => None,
                    },
                })
                .collect();
            let total = all.len();
            let facts: Vec<FactRow> = all
                .into_iter()
                .filter(|f| crate::ai::fact_matches_query(&f.text, f.category.as_deref(), filter))
                .collect();
            let sel = if facts.is_empty() {
                0
            } else {
                (*selected).min(facts.len().saturating_sub(1))
            };
            Some(Overlay::Dossier(DossierView {
                facts,
                selected: sel,
                draft: draft.clone(),
                category: category.clone(),
                filter: filter.clone(),
                total,
            }))
        }
        Some(OverlayState::ContextNotes {
            selected,
            draft,
            when,
            filter,
        }) => {
            let (chat_title, guid) = state
                .open_chat_guid
                .as_ref()
                .and_then(|g| {
                    data.chats
                        .iter()
                        .find(|c| &c.guid == g)
                        .map(|c| (c.name.clone(), g.clone()))
                })
                .unwrap_or_else(|| ("Conversation".into(), String::new()));
            let all: Vec<FactRow> = if guid.is_empty() {
                Vec::new()
            } else {
                crate::ai::load_context_notes(&guid)
                    .into_iter()
                    .map(|n| FactRow {
                        text: n.text,
                        category: n.when,
                    })
                    .collect()
            };
            let total = all.len();
            let notes: Vec<FactRow> = all
                .into_iter()
                .filter(|f| crate::ai::fact_matches_query(&f.text, f.category.as_deref(), filter))
                .collect();
            let sel = if notes.is_empty() {
                0
            } else {
                (*selected).min(notes.len().saturating_sub(1))
            };
            Some(Overlay::ContextNotes(ContextNotesView {
                chat_title,
                notes,
                selected: sel,
                draft: draft.clone(),
                when: when.clone(),
                filter: filter.clone(),
                total,
            }))
        }
        Some(OverlayState::DraftReview) => {
            let d = &state.ai.draft_review;
            Some(Overlay::DraftReview(DraftReviewView {
                loading: d.loading,
                score: d.score,
                fit: d.fit.clone(),
                summary: d.summary.clone(),
                issues: d.issues.clone(),
                rewrite: d.rewrite.clone(),
                error: d.error.clone(),
                model: d.model.clone(),
            }))
        }
        Some(OverlayState::AiCoach) => {
            let coach = &state.ai.coach;
            let chat_title = state
                .open_chat_guid
                .as_ref()
                .and_then(|g| data.chats.iter().find(|c| &c.guid == g))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Chat".into());
            let turns: Vec<AiCoachTurnView> = coach
                .turns
                .iter()
                .skip(2)
                .filter(|t| t.role == "user" || t.role == "assistant")
                .map(|t| AiCoachTurnView {
                    is_user: t.role == "user",
                    text: t.content.clone(),
                })
                .collect();
            Some(Overlay::AiCoach(AiCoachView {
                mode_label: coach.mode.label().to_string(),
                chat_title,
                turns,
                draft: coach.draft.clone(),
                loading: coach.loading,
                error: coach.error.clone(),
                stale_hint: false,
            }))
        }
        Some(OverlayState::NeedsYou {
            filter,
            selected,
            show_ignored,
        }) => {
            let inbox: Vec<_> = data
                .chats
                .iter()
                .filter(|chat| !super::marks::is_marked(chat, &data.marks))
                .cloned()
                .collect();
            let index = super::needs_you::index_needs_you(
                &inbox,
                &state.noise_guids,
                now_ms,
                |_| Vec::new(),
                &state.needs_you,
                *show_ignored,
            );
            let q = filter.trim().to_ascii_lowercase();
            let rows: Vec<NeedsYouRow> = index
                .visible
                .into_iter()
                .filter(|i| {
                    q.is_empty()
                        || i.title.to_ascii_lowercase().contains(&q)
                        || i.beat.to_ascii_lowercase().contains(&q)
                        || i.kind.label().to_ascii_lowercase().contains(&q)
                })
                .map(|i| {
                    let ignored = state
                        .needs_you
                        .dismissal(&i.chat_guid)
                        .is_some_and(|d| matches!(d.mode, tm_client::NeedsYouDismissMode::Ignore));
                    NeedsYouRow {
                        kind_label: i.kind.label().to_string(),
                        chat_guid: i.chat_guid,
                        title: i.title,
                        beat: i.beat,
                        age_label: i.age_label,
                        ignored,
                    }
                })
                .collect();
            let chips: Vec<NeedsYouChip> = [
                tm_client::NeedsYouKindKey::Waiting,
                tm_client::NeedsYouKindKey::Promised,
                tm_client::NeedsYouKindKey::Cold,
                tm_client::NeedsYouKindKey::Noise,
            ]
            .into_iter()
            .map(|key| {
                let kind = super::needs_you::NeedsYouKind::from_key(key);
                let key_str = match key {
                    tm_client::NeedsYouKindKey::Waiting => "waiting",
                    tm_client::NeedsYouKindKey::Promised => "promised",
                    tm_client::NeedsYouKindKey::Cold => "cold",
                    tm_client::NeedsYouKindKey::Noise => "noise",
                };
                NeedsYouChip {
                    key: key_str.into(),
                    label: key.label().to_string(),
                    count: index.kind_counts.get(&kind).copied().unwrap_or(0),
                    enabled: state.needs_you.kind_enabled(key),
                }
            })
            .collect();
            let sel = if rows.is_empty() {
                0
            } else {
                (*selected).min(rows.len().saturating_sub(1))
            };
            Some(Overlay::NeedsYou(NeedsYouView {
                filter: filter.clone(),
                items: rows,
                selected: sel,
                age_label: state.needs_you.age_label(),
                chips,
                hint: index.hint,
                show_ignored: *show_ignored,
            }))
        }
        Some(OverlayState::AgentPending { selected }) => {
            let items: Vec<AgentPendingRowView> = state
                .agent_pending
                .iter()
                .map(|e| AgentPendingRowView {
                    client_id: e.client_id.clone(),
                    chat_label: agent_chat_label(e, &data.chats),
                    preview: truncate_preview(&e.text, 120),
                })
                .collect();
            let sel = if items.is_empty() {
                0
            } else {
                (*selected).min(items.len().saturating_sub(1))
            };
            Some(Overlay::AgentPending(AgentPendingView {
                items,
                selected: sel,
            }))
        }
        Some(OverlayState::Spam { selected }) => {
            let rows: Vec<SpamRow> = super::marks::spam_contacts(&data.chats, &data.marks)
                .into_iter()
                .map(|row| SpamRow {
                    handle: row.handle,
                    title: row.title,
                    status_label: row.status.as_str().to_string(),
                    chat_guid: row.chat_guid,
                })
                .collect();
            let sel = if rows.is_empty() {
                0
            } else {
                (*selected).min(rows.len().saturating_sub(1))
            };
            Some(Overlay::Spam(SpamView {
                rows,
                selected: sel,
            }))
        }
        Some(OverlayState::SavedMessages { filter, selected }) => {
            let q = filter.trim().to_ascii_lowercase();
            let mut items: Vec<SavedMessageRow> = state
                .message_saves
                .iter()
                .map(|s| SavedMessageRow {
                    message_guid: s.message_guid.clone(),
                    chat_guid: s.chat_guid.clone(),
                    chat_title: chat_title(data, &s.chat_guid),
                    snippet: s.snippet.clone(),
                    pinned_in_chat: s.pinned_in_chat,
                    saved_label: format_saved_ms(s.saved_ms, now_ms),
                })
                .filter(|r| {
                    q.is_empty()
                        || r.snippet.to_ascii_lowercase().contains(&q)
                        || r.chat_title.to_ascii_lowercase().contains(&q)
                })
                .collect();
            items.sort_by(|a, b| b.saved_label.cmp(&a.saved_label));
            let sel = if items.is_empty() {
                0
            } else {
                (*selected).min(items.len().saturating_sub(1))
            };
            Some(Overlay::SavedMessages(SavedMessagesView {
                filter: filter.clone(),
                items,
                selected: sel,
            }))
        }
        Some(OverlayState::Todos { filter, selected }) => {
            let q = filter.trim().to_ascii_lowercase();
            let open_count = state.message_todos.iter().filter(|t| !t.done).count();
            let mut items: Vec<TodoRow> = state
                .message_todos
                .iter()
                .map(|t| TodoRow {
                    id: t.id.clone(),
                    chat_guid: t.chat_guid.clone(),
                    chat_title: chat_title(data, &t.chat_guid),
                    text: t.text.clone(),
                    done: t.done,
                    message_guid: t.message_guid.clone(),
                })
                .filter(|r| {
                    q.is_empty()
                        || r.text.to_ascii_lowercase().contains(&q)
                        || r.chat_title.to_ascii_lowercase().contains(&q)
                })
                .collect();
            items.sort_by(|a, b| a.done.cmp(&b.done).then_with(|| b.text.cmp(&a.text)));
            let sel = if items.is_empty() {
                0
            } else {
                (*selected).min(items.len().saturating_sub(1))
            };
            Some(Overlay::Todos(TodosView {
                filter: filter.clone(),
                items,
                selected: sel,
                open_count,
            }))
        }
        Some(OverlayState::Reminders { filter, selected }) => {
            let q = filter.trim().to_ascii_lowercase();
            let mut items: Vec<ReminderRow> = state
                .message_reminders
                .iter()
                .filter(|r| !r.dismissed)
                .map(|r| ReminderRow {
                    id: r.id.clone(),
                    chat_guid: r.chat_guid.clone(),
                    chat_title: chat_title(data, &r.chat_guid),
                    text: r.text.clone(),
                    when_label: format_remind_at(r.remind_at_ms, now_ms),
                    status: if r.fired {
                        "due".into()
                    } else if r.remind_at_ms <= now_ms {
                        "due".into()
                    } else {
                        "scheduled".into()
                    },
                    message_guid: r.message_guid.clone(),
                })
                .filter(|row| {
                    q.is_empty()
                        || row.text.to_ascii_lowercase().contains(&q)
                        || row.chat_title.to_ascii_lowercase().contains(&q)
                })
                .collect();
            items.sort_by(|a, b| a.when_label.cmp(&b.when_label));
            let sel = if items.is_empty() {
                0
            } else {
                (*selected).min(items.len().saturating_sub(1))
            };
            Some(Overlay::Reminders(RemindersView {
                filter: filter.clone(),
                items,
                selected: sel,
            }))
        }
        Some(OverlayState::Tone) => {
            let profile = crate::ai::load_tone();
            let effective = crate::ai::tone_prompt_block();
            let mut summary_lines: Vec<String> = effective
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
                .take(12)
                .collect();
            if summary_lines.is_empty() {
                summary_lines.push("No tone mined yet — keep typing.".into());
            }
            if profile.mining_paused {
                summary_lines.insert(0, "Mining paused".into());
            }
            Some(Overlay::Tone(ToneView {
                mining_paused: profile.mining_paused,
                sample_count: profile.sample_count,
                summary_lines,
                selected: 0,
            }))
        }
        // GUI owns MessageSearch / Album rendering from AppState.
        Some(OverlayState::MessageSearch) | Some(OverlayState::Album) => None,
        None => None,
    }
}

fn chat_title(data: &DataSnapshot, chat_guid: &str) -> String {
    data.chats
        .iter()
        .find(|c| c.guid == chat_guid)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| chat_guid.chars().take(12).collect())
}

fn format_saved_ms(saved_ms: i64, now_ms: i64) -> String {
    let days = (now_ms - saved_ms).max(0) / 86_400_000;
    if days == 0 {
        "today".into()
    } else if days == 1 {
        "yesterday".into()
    } else {
        format!("{days}d ago")
    }
}

fn format_remind_at(at_ms: i64, now_ms: i64) -> String {
    let delta = at_ms - now_ms;
    if delta <= 0 {
        "now".into()
    } else if delta < 3_600_000 {
        format!("{}m", (delta / 60_000).max(1))
    } else if delta < 86_400_000 {
        format!("{}h", delta / 3_600_000)
    } else {
        format!("{}d", delta / 86_400_000)
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use tm_proto::model::{ChatKind, MessageKind, Participant};
    use tm_proto::Message;

    fn chat_direct() -> Chat {
        Chat {
            guid: "c1".into(),
            kind: ChatKind::Direct,
            name: "Alex".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+1".into(),
                name: Some("Alex".into()),
            }],
            last_message: None,
            last_activity_ms: 100,
            unread_count: 1,
            archived: false,
        }
    }

    fn msg(guid: &str, from_me: bool, ms: i64, text: &str) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "c1".into(),
            is_from_me: from_me,
            sender: if from_me {
                None
            } else {
                Some(Participant {
                    handle: "+1".into(),
                    name: Some("Alex".into()),
                })
            },
            kind: MessageKind::Text,
            text: text.into(),
            sent_ms: ms,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: if from_me {
                Some(DeliveryState::Delivered)
            } else {
                None
            },
            client_id: None,
            reply_to_guid: None,
            attachments: vec![],
            reactions: vec![],
        }
    }

    #[test]
    fn pending_replaced_by_confirmed_same_key() {
        let chat = chat_direct();
        let mut m = msg("real", true, 2000, "hi");
        m.client_id = Some("cid".into());
        let pending = vec![tm_client::PendingMessage {
            client_id: "cid".into(),
            text: "hi".into(),
            created_ms: 1000,
            state: "sending".into(),
            error: None,
        }];
        let thread = build_thread(
            &chat,
            &[m],
            &pending,
            0,
            0,
            false,
            false,
            0,
            tm_client::NoiseFilterMode::All,
            &[],
        );
        let keys: Vec<_> = thread
            .items
            .iter()
            .filter_map(|i| match i {
                ThreadItem::Bubble(b) => Some(b.key.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(keys, vec!["cid"]);
    }

    #[test]
    fn day_separators_use_offset() {
        let chat = chat_direct();
        let msgs = vec![
            msg("a", false, 86_400_000, "d1"),
            msg("b", false, 86_400_000 + 1000, "d1b"),
            msg("c", false, 2 * 86_400_000, "d2"),
        ];
        let thread = build_thread(
            &chat,
            &msgs,
            &[],
            0,
            0,
            false,
            false,
            0,
            tm_client::NoiseFilterMode::All,
            &[],
        );
        let sep_count = thread
            .items
            .iter()
            .filter(|i| matches!(i, ThreadItem::DaySeparator { .. }))
            .count();
        assert_eq!(sep_count, 2);
    }

    #[test]
    fn failed_pending_status() {
        let chat = chat_direct();
        let pending = vec![tm_client::PendingMessage {
            client_id: "x".into(),
            text: "nope".into(),
            created_ms: 1,
            state: "failed".into(),
            error: Some("offline".into()),
        }];
        let thread = build_thread(
            &chat,
            &[],
            &pending,
            0,
            0,
            false,
            false,
            0,
            tm_client::NoiseFilterMode::All,
            &[],
        );
        let b = thread
            .items
            .iter()
            .find_map(|i| match i {
                ThreadItem::Bubble(b) => Some(b),
                _ => None,
            })
            .expect("expected bubble");
        assert!(matches!(b.status, BubbleStatus::Failed { .. }));
    }

    #[test]
    fn filter_and_sort_chats() {
        let mut state = AppState::default();
        state.chat_filter = "bob".into();
        let data = DataSnapshot {
            chats: vec![
                Chat {
                    guid: "1".into(),
                    kind: ChatKind::Direct,
                    name: "Bob".into(),
                    group_name: None,
                    service: "iMessage".into(),
                    participants: vec![],
                    last_message: None,
                    last_activity_ms: 50,
                    unread_count: 0,
                    archived: false,
                },
                Chat {
                    guid: "2".into(),
                    kind: ChatKind::Direct,
                    name: "Alex".into(),
                    group_name: None,
                    service: "iMessage".into(),
                    participants: vec![],
                    last_message: None,
                    last_activity_ms: 200,
                    unread_count: 0,
                    archived: false,
                },
            ],
            ..Default::default()
        };
        let vm = build_view_model(&state, &data, 0, 0, true);
        assert_eq!(vm.chats.len(), 1);
        assert_eq!(vm.chats[0].title, "Bob");
    }

    #[test]
    fn open_chat_clears_unread_badge() {
        let mut state = AppState::default();
        let data = DataSnapshot {
            chats: vec![chat_direct()],
            ..Default::default()
        };
        let before = build_view_model(&state, &data, 0, 0, true);
        assert_eq!(before.chats[0].unread, 1);

        state.open_chat_guid = Some("c1".into());
        state.mark_chat_viewed("c1", 100);
        let open = build_view_model(&state, &data, 0, 0, true);
        assert_eq!(open.chats[0].unread, 0);

        state.open_chat_guid = None;
        let after = build_view_model(&state, &data, 0, 0, true);
        assert_eq!(after.chats[0].unread, 0);

        let mut newer = chat_direct();
        newer.last_activity_ms = 200;
        newer.unread_count = 1;
        let data2 = DataSnapshot {
            chats: vec![newer],
            ..Default::default()
        };
        let fresh = build_view_model(&state, &data2, 0, 0, true);
        assert_eq!(fresh.chats[0].unread, 1);
    }

    #[test]
    fn favorites_sort_before_recent() {
        let mut state = AppState::default();
        state.favorite_guids = vec!["1".into()];
        let data = DataSnapshot {
            chats: vec![
                Chat {
                    guid: "1".into(),
                    kind: ChatKind::Direct,
                    name: "Old Fav".into(),
                    group_name: None,
                    service: "iMessage".into(),
                    participants: vec![],
                    last_message: None,
                    last_activity_ms: 10,
                    unread_count: 0,
                    archived: false,
                },
                Chat {
                    guid: "2".into(),
                    kind: ChatKind::Direct,
                    name: "New".into(),
                    group_name: None,
                    service: "iMessage".into(),
                    participants: vec![],
                    last_message: None,
                    last_activity_ms: 999,
                    unread_count: 0,
                    archived: false,
                },
            ],
            ..Default::default()
        };
        let vm = build_view_model(&state, &data, 0, 0, true);
        assert_eq!(vm.chats[0].guid, "1");
        assert!(vm.chats[0].favorited);
        assert_eq!(vm.favorite_count, 1);
        assert_eq!(vm.chats[1].guid, "2");
    }
}
