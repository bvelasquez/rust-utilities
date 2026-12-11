//! In-memory decoded attachment images + pending download tracking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use image::DynamicImage;

use super::{encode_preview_fit, ImageThumb, PREVIEW_MAX_COLS, PREVIEW_MAX_ROWS};

#[derive(Debug, Clone)]
pub struct ReadyImage {
    pub image: Arc<DynamicImage>,
    /// Pre-rendered large braille preview (selected bubble).
    pub preview: ImageThumb,
}

#[derive(Debug, Clone)]
pub enum ThumbStatus {
    Pending,
    Ready(ReadyImage),
    Failed(String),
}

#[derive(Debug, Default, Clone)]
pub struct ImageCache {
    entries: HashMap<String, ThumbStatus>,
    /// Attachment ids already spawned for download this session.
    in_flight: HashSet<String>,
}

impl ImageCache {
    pub fn get(&self, attachment_id: &str) -> Option<&ThumbStatus> {
        self.entries.get(attachment_id)
    }

    pub fn is_pending_or_ready(&self, attachment_id: &str) -> bool {
        matches!(
            self.entries.get(attachment_id),
            Some(ThumbStatus::Pending | ThumbStatus::Ready(_))
        ) || self.in_flight.contains(attachment_id)
    }

    pub fn mark_pending(&mut self, attachment_id: &str) {
        self.in_flight.insert(attachment_id.to_string());
        self.entries
            .entry(attachment_id.to_string())
            .or_insert(ThumbStatus::Pending);
    }

    pub fn finish_ok(&mut self, attachment_id: String, img: DynamicImage) {
        self.in_flight.remove(&attachment_id);
        let preview = encode_preview_fit(&img, PREVIEW_MAX_COLS, PREVIEW_MAX_ROWS);
        self.entries.insert(
            attachment_id,
            ThumbStatus::Ready(ReadyImage {
                image: Arc::new(img),
                preview,
            }),
        );
    }

    pub fn finish_err(&mut self, attachment_id: String, err: String) {
        self.in_flight.remove(&attachment_id);
        self.entries
            .insert(attachment_id, ThumbStatus::Failed(err));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.in_flight.clear();
    }
}
