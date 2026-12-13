//! Queue AI suggested replies as one-tap Ready Replies (favorites, non-noise).

use tm_proto::Chat;

use super::app_state::{AppState, ReadyReply};
use super::noise;

/// After successful Brief analysis, stage the first suggested reply when eligible.
pub fn maybe_queue_ready_reply(
    state: &mut AppState,
    chat: &Chat,
    suggested_replies: &[String],
    now_ms: i64,
) {
    if !state.is_favorite(&chat.guid) {
        return;
    }
    if noise::is_noise_chat(chat, &state.noise_guids) {
        return;
    }
    let Some(draft) = suggested_replies
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let draft = draft.to_string();
    if let Some(pos) = state
        .ready_replies
        .iter()
        .position(|r| r.chat_guid == chat.guid)
    {
        state.ready_replies[pos] = ReadyReply {
            chat_guid: chat.guid.clone(),
            chat_title: chat.name.clone(),
            draft,
            created_ms: now_ms,
        };
        return;
    }
    state.ready_replies.push(ReadyReply {
        chat_guid: chat.guid.clone(),
        chat_title: chat.name.clone(),
        draft,
        created_ms: now_ms,
    });
}
