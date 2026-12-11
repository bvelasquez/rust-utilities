//! Pixel-graphics image preview (Kitty / Sixel / iTerm2) via ratatui-image.
//!
//! Falls back to Unicode braille when the terminal has no graphics protocol.

use image::DynamicImage;
use ratatui::layout::Rect;
use ratatui::Frame;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{StatefulImage, Resize};

pub struct GraphicsHost {
    picker: Picker,
    /// True when Kitty/Sixel/iTerm2 (not halfblocks).
    pub pixel_capable: bool,
    protocol_name: &'static str,
    /// Currently bound attachment + render state.
    bound_id: Option<String>,
    protocol: Option<StatefulProtocol>,
}

impl std::fmt::Debug for GraphicsHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphicsHost")
            .field("pixel_capable", &self.pixel_capable)
            .field("protocol_name", &self.protocol_name)
            .field("bound_id", &self.bound_id)
            .field("protocol_bound", &self.protocol.is_some())
            .finish()
    }
}

impl GraphicsHost {
    /// Query the terminal after raw mode is enabled. Safe to call once at startup.
    pub fn probe() -> Self {
        match Picker::from_query_stdio() {
            Ok(picker) => {
                let kind = picker.protocol_type();
                let pixel_capable = !matches!(kind, ProtocolType::Halfblocks);
                let protocol_name = match kind {
                    ProtocolType::Kitty => "kitty",
                    ProtocolType::Sixel => "sixel",
                    ProtocolType::Iterm2 => "iterm2",
                    ProtocolType::Halfblocks => "braille",
                };
                tracing::info!(
                    protocol = protocol_name,
                    font = ?picker.font_size(),
                    "image graphics probe"
                );
                Self {
                    picker,
                    pixel_capable,
                    protocol_name,
                    bound_id: None,
                    protocol: None,
                }
            }
            Err(err) => {
                tracing::warn!("image graphics probe failed ({err}); using braille fallback");
                Self {
                    picker: Picker::halfblocks(),
                    pixel_capable: false,
                    protocol_name: "braille",
                    bound_id: None,
                    protocol: None,
                }
            }
        }
    }

    pub fn protocol_name(&self) -> &'static str {
        self.protocol_name
    }

    pub fn clear(&mut self) {
        self.bound_id = None;
        self.protocol = None;
    }

    /// Bind (or rebind) the selected attachment image for pixel rendering.
    pub fn bind(&mut self, attachment_id: &str, image: &DynamicImage) {
        if self.bound_id.as_deref() == Some(attachment_id) && self.protocol.is_some() {
            return;
        }
        if !self.pixel_capable {
            self.clear();
            return;
        }
        self.protocol = Some(self.picker.new_resize_protocol(image.clone()));
        self.bound_id = Some(attachment_id.to_string());
    }

    pub fn bound_id(&self) -> Option<&str> {
        self.bound_id.as_deref()
    }

    /// Paint the bound image into `area` (Kitty/Sixel/iTerm). No-op if unbound.
    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        if area.width < 2 || area.height < 2 {
            return;
        }
        let Some(ref mut proto) = self.protocol else {
            return;
        };
        let widget = StatefulImage::new().resize(Resize::Fit(None));
        frame.render_stateful_widget(widget, area, proto);
        if let Some(Err(err)) = proto.last_encoding_result() {
            tracing::warn!("image encode failed: {err}");
        }
    }
}

