mod chat_list;
mod helpers;
mod operate_strip;
mod overlays;
mod status;
mod thread;

pub use chat_list::show_chat_list;
pub use operate_strip::show_operate_strip;
pub use overlays::show_overlays;
pub use status::show_status;
pub use thread::{activate_feel_mode, queue_send, show_thread, toggle_ai_strip};

pub fn one_line(text: &str, max_chars: usize) -> String {
    let mut out: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max_chars)
        .collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}
