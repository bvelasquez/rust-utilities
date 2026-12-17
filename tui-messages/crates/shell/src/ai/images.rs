//! Caption thread photos once, cache the text, and feed it to Brief / Feel / coach.
//!
//! Vision calls are skipped on a cache hit. Failures leave the prompt with
//! attachment metadata only so analysis can still run.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::{data_dir, AiClient, AiConfig, Client};
use tm_proto::{AttachmentMeta, Message};

use crate::media::{decode_image, jpeg_for_vision, looks_like_image, VISION_MAX_EDGE};

/// Newest images captioned per analysis window.
pub const MAX_ANALYSIS_IMAGES: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CaptionFile {
    caption: String,
    #[serde(default)]
    updated_ms: i64,
}

fn caption_dir() -> PathBuf {
    data_dir().join("ai_image_captions")
}

fn safe_id(attachment_id: &str) -> String {
    attachment_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn caption_path(attachment_id: &str) -> PathBuf {
    caption_dir().join(format!("{}.json", safe_id(attachment_id)))
}

/// Cached caption for one attachment, if a previous vision call succeeded.
pub fn load_caption(attachment_id: &str) -> Option<String> {
    let raw = std::fs::read_to_string(caption_path(attachment_id)).ok()?;
    let file: CaptionFile = serde_json::from_str(&raw).ok()?;
    let caption = file.caption.trim().to_string();
    if caption.is_empty() {
        None
    } else {
        Some(caption)
    }
}

pub fn save_caption(attachment_id: &str, caption: &str, now_ms: i64) -> std::io::Result<()> {
    let caption = caption.trim();
    if caption.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(caption_dir())?;
    let file = CaptionFile {
        caption: caption.to_string(),
        updated_ms: now_ms,
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    std::fs::write(caption_path(attachment_id), data)
}

pub fn attachment_is_image(att: &AttachmentMeta) -> bool {
    looks_like_image(att.mime.as_deref(), att.name.as_deref())
}

/// Image attachments in the window, newest message first, capped.
pub fn window_images(messages: &[Message]) -> Vec<(String, AttachmentMeta)> {
    let mut ordered: Vec<&Message> = messages.iter().filter(|m| !m.retracted).collect();
    ordered.sort_by(|a, b| b.sent_ms.cmp(&a.sent_ms).then_with(|| b.guid.cmp(&a.guid)));
    let mut out = Vec::new();
    for message in ordered {
        for att in &message.attachments {
            if !attachment_is_image(att) {
                continue;
            }
            if out
                .iter()
                .any(|(_, existing): &(String, AttachmentMeta)| existing.id == att.id)
            {
                continue;
            }
            out.push((message.guid.clone(), att.clone()));
            if out.len() >= MAX_ANALYSIS_IMAGES {
                return out;
            }
        }
    }
    out
}

/// Captions already on disk for images in this window.
pub fn cached_captions(messages: &[Message]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (_, att) in window_images(messages) {
        if let Some(caption) = load_caption(&att.id) {
            map.insert(att.id, caption);
        }
    }
    map
}

/// Images in the window that still need a vision call.
pub fn uncached_window_images(messages: &[Message]) -> Vec<(String, AttachmentMeta)> {
    window_images(messages)
        .into_iter()
        .filter(|(_, att)| load_caption(&att.id).is_none())
        .collect()
}

/// Download, caption, and cache uncached images. Cache hits skip the vision call.
pub async fn ensure_image_captions(
    ai: &AiConfig,
    media: &Client,
    messages: &[Message],
) -> HashMap<String, String> {
    let mut captions = cached_captions(messages);
    let missing = uncached_window_images(messages);
    if missing.is_empty() {
        return captions;
    }
    let Ok(client) = AiClient::from_config(ai) else {
        return captions;
    };
    let now_ms = now_ms();
    for (message_guid, att) in missing {
        match caption_one(&client, media, &message_guid, &att).await {
            Ok(caption) => {
                let _ = save_caption(&att.id, &caption, now_ms);
                captions.insert(att.id, caption);
            }
            Err(err) => {
                tracing::debug!(attachment = %att.id, "image caption skipped: {err}");
            }
        }
    }
    captions
}

async fn caption_one(
    client: &AiClient,
    media: &Client,
    message_guid: &str,
    att: &AttachmentMeta,
) -> Result<String, String> {
    let path = media
        .download_attachment(&att.id, Some(message_guid))
        .await
        .map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&path).map_err(|e| format!("read attachment: {e}"))?;
    let _ = std::fs::remove_file(&path);
    let img = decode_image(&bytes, att.mime.as_deref(), att.name.as_deref())?;
    let jpeg = jpeg_for_vision(&img, VISION_MAX_EDGE)?;
    let caption = client
        .caption_image(&jpeg)
        .await
        .map_err(|e| e.to_string())?;
    Ok(trim_caption(&caption))
}

fn trim_caption(caption: &str) -> String {
    let flat = caption.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 400;
    if flat.chars().count() <= MAX {
        flat
    } else {
        flat.chars().take(MAX).collect()
    }
}

/// Short token mixed into the Brief/Feel fingerprint.
pub fn caption_fingerprint_token(messages: &[Message]) -> u64 {
    let mut sig = 0u64;
    for (_, att) in window_images(messages) {
        sig = sig
            .wrapping_mul(31)
            .wrapping_add(att.id.len() as u64)
            .wrapping_add(hash_str(&att.id));
        if let Some(caption) = load_caption(&att.id) {
            sig = sig.wrapping_add(hash_str(&caption)).wrapping_add(1);
        }
    }
    sig
}

fn hash_str(s: &str) -> u64 {
    s.bytes()
        .fold(0u64, |acc, b| acc.wrapping_mul(131).wrapping_add(b as u64))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Prompt fragment for one attachment.
pub fn attachment_prompt_bit(att: &AttachmentMeta, caption: Option<&str>) -> String {
    let name = att
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    if attachment_is_image(att) {
        match caption.map(str::trim).filter(|s| !s.is_empty()) {
            Some(caption) => format!("[image: {name}] {caption}"),
            None => format!("[image: {name}]"),
        }
    } else {
        format!("[attachment: {name}]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::test_env::TmDataDirGuard;
    use tm_proto::model::MessageKind;

    fn image_msg(guid: &str, att_id: &str, ms: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "c".into(),
            is_from_me: false,
            sender: None,
            kind: MessageKind::Attachment,
            text: String::new(),
            sent_ms: ms,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: None,
            client_id: None,
            reply_to_guid: None,
            attachments: vec![AttachmentMeta {
                id: att_id.into(),
                name: Some("photo.jpg".into()),
                mime: Some("image/jpeg".into()),
                size: Some(12),
            }],
            reactions: vec![],
        }
    }

    #[test]
    fn cache_round_trip_and_prompt_bit() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        assert!(load_caption("att-1").is_none());
        save_caption("att-1", "  a red bicycle by a fence  ", 9).unwrap();
        assert_eq!(
            load_caption("att-1").as_deref(),
            Some("a red bicycle by a fence")
        );
        let att = AttachmentMeta {
            id: "att-1".into(),
            name: Some("photo.jpg".into()),
            mime: Some("image/jpeg".into()),
            size: None,
        };
        let bit = attachment_prompt_bit(&att, load_caption("att-1").as_deref());
        assert!(bit.contains("[image: photo.jpg]"));
        assert!(bit.contains("red bicycle"));
    }

    #[test]
    fn window_images_caps_newest_first() {
        let mut messages = Vec::new();
        for i in 0..6 {
            messages.push(image_msg(&format!("m{i}"), &format!("att-{i}"), i * 10));
        }
        let picked = window_images(&messages);
        assert_eq!(picked.len(), MAX_ANALYSIS_IMAGES);
        assert_eq!(picked[0].1.id, "att-5");
        assert_eq!(picked[3].1.id, "att-2");
    }

    #[test]
    fn cache_hit_skips_second_vision_call() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        let messages = vec![image_msg("m1", "att-hit", 10)];
        assert_eq!(uncached_window_images(&messages).len(), 1);
        save_caption("att-hit", "two coffee cups on a table", 1).unwrap();
        // ensure_image_captions returns before any download or vision call
        // when this list is empty.
        assert!(uncached_window_images(&messages).is_empty());
        assert_eq!(
            cached_captions(&messages)
                .get("att-hit")
                .map(String::as_str),
            Some("two coffee cups on a table")
        );
    }
}
