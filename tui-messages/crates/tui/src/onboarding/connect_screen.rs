//! Pure state machine for the interactive connect form (no terminal I/O).

use tm_client::connect::{CheckResult, DiscoveredServer};
use tm_proto::pair::normalize_code;
use tm_proto::{LinkError, TmLink};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Server,
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectAction {
    None,
    Submit,
    Quit,
    ToggleDiagnostics,
}

#[derive(Debug, Clone)]
pub struct ConnectScreen {
    pub title: String,
    pub server_input: String,
    pub code_input: String,
    pub discovered: Vec<DiscoveredServer>,
    pub discovery_searching: bool,
    pub list_index: usize,
    pub focus: Field,
    pub error: Option<String>,
    pub hint: String,
    pub show_diagnostics: bool,
    pub diagnostics: Vec<CheckResult>,
    pub status_message: Option<String>,
}

impl Default for ConnectScreen {
    fn default() -> Self {
        Self {
            title: "Connect to your Mac".into(),
            server_input: String::new(),
            code_input: String::new(),
            discovered: Vec::new(),
            discovery_searching: true,
            list_index: 0,
            focus: Field::Server,
            error: None,
            hint: "On your Mac run: tmd pair".into(),
            show_diagnostics: false,
            diagnostics: Vec::new(),
            status_message: None,
        }
    }
}

impl ConnectScreen {
    pub fn code_display(&self) -> String {
        format_code_typed(&self.code_input)
    }

    pub fn on_discovered(&mut self, servers: Vec<DiscoveredServer>, still_searching: bool) {
        self.discovered = servers;
        self.discovery_searching = still_searching;
        if self.list_index >= self.discovered.len() && !self.discovered.is_empty() {
            self.list_index = 0;
        }
        if self.discovered.len() == 1 && self.server_input.is_empty() {
            self.list_index = 0;
            self.apply_list_selection();
        }
    }

    pub fn handle_key(&mut self, key: KeyAction) -> ConnectAction {
        if key == KeyAction::Quit {
            return ConnectAction::Quit;
        }
        if key == KeyAction::ToggleDiagnostics {
            self.show_diagnostics = !self.show_diagnostics;
            return ConnectAction::ToggleDiagnostics;
        }
        match key {
            KeyAction::Tab => {
                self.focus = match self.focus {
                    Field::Server => Field::Code,
                    Field::Code => Field::Server,
                };
            }
            KeyAction::Up => {
                if !self.discovered.is_empty() && self.list_index > 0 {
                    self.list_index -= 1;
                    self.apply_list_selection();
                }
            }
            KeyAction::Down => {
                if !self.discovered.is_empty() && self.list_index + 1 < self.discovered.len() {
                    self.list_index += 1;
                    self.apply_list_selection();
                }
            }
            KeyAction::Char(c) => self.insert_char(c),
            KeyAction::Backspace => self.backspace(),
            KeyAction::Submit => {
                if self.ready_to_submit() {
                    return ConnectAction::Submit;
                }
                self.error = Some("Enter the server and a complete pairing code.".into());
            }
            KeyAction::Quit | KeyAction::ToggleDiagnostics => {}
        }
        ConnectAction::None
    }

    fn apply_list_selection(&mut self) {
        if let Some(s) = self.discovered.get(self.list_index) {
            self.server_input = format!("{}:{}", s.host, s.port);
        }
    }

    fn insert_char(&mut self, c: char) {
        self.error = None;
        match self.focus {
            Field::Server => self.server_input.push(c),
            Field::Code => {
                if c.is_ascii_alphanumeric() || c == '-' {
                    self.code_input.push(c.to_ascii_uppercase());
                }
            }
        }
        self.maybe_autofill_from_server();
    }

    fn backspace(&mut self) {
        match self.focus {
            Field::Server => {
                self.server_input.pop();
            }
            Field::Code => {
                self.code_input.pop();
            }
        }
    }

    pub fn apply_paste(&mut self, text: &str) {
        self.error = None;
        let trimmed: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        if trimmed.contains("://") {
            self.server_input = trimmed;
            self.maybe_autofill_from_server();
            return;
        }
        match self.focus {
            Field::Server => {
                for c in trimmed.chars() {
                    self.server_input.push(c);
                }
            }
            Field::Code => {
                for c in trimmed.chars() {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        self.code_input.push(c.to_ascii_uppercase());
                    }
                }
            }
        }
    }

    fn maybe_autofill_from_server(&mut self) {
        if let Ok(link) = TmLink::parse(&self.server_input) {
            if self.server_input.contains("://") {
                self.server_input = format!("{}:{}", link.host, link.port);
            }
            if let Some(code) = link.code {
                self.code_input = code.replace('-', "");
            }
        }
    }

    pub fn ready_to_submit(&self) -> bool {
        resolve_link_and_code(self).is_ok()
    }

    pub fn resolved(&self) -> Result<(TmLink, String), String> {
        resolve_link_and_code(self)
    }

    pub fn set_error(&mut self, msg: String) {
        self.error = Some(msg);
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Char(char),
    Backspace,
    Tab,
    Up,
    Down,
    Submit,
    Quit,
    ToggleDiagnostics,
}

fn resolve_link_and_code(screen: &ConnectScreen) -> Result<(TmLink, String), String> {
    let server = screen.server_input.trim();
    if server.is_empty() {
        return Err("Enter a server address.".into());
    }
    let link = TmLink::parse(server).map_err(|e: LinkError| e.to_string())?;
    let code = if let Some(c) = link.code.clone() {
        c
    } else {
        normalize_code(&screen.code_input)
            .ok_or_else(|| String::from("Enter the 8-character pairing code."))?
    };
    Ok((link, code))
}

pub fn format_code_typed(raw: &str) -> String {
    let mut clean = String::new();
    for c in raw.chars() {
        if c == '-' || c.is_whitespace() {
            continue;
        }
        clean.push(c.to_ascii_uppercase());
        if clean.len() >= 8 {
            break;
        }
    }
    if clean.len() <= 4 {
        clean
    } else {
        format!("{}-{}", &clean[..4], &clean[4..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_client::connect::DiscoveryVia;

    fn sample_server() -> DiscoveredServer {
        DiscoveredServer {
            name: "Mac".into(),
            host: "my-mac.ts.net".into(),
            port: 7878,
            via: DiscoveryVia::Mdns,
            server_id: "srv1".into(),
            protocol: 1,
        }
    }

    #[test]
    fn code_live_format() {
        assert_eq!(format_code_typed("k7qx"), "K7QX");
        assert_eq!(format_code_typed("k7qx92mf"), "K7QX-92MF");
    }

    #[test]
    fn paste_link_autofill() {
        let mut s = ConnectScreen::default();
        s.apply_paste("tm://host:7878?code=abcd-efgh");
        assert_eq!(s.server_input, "host:7878");
        assert!(!s.code_input.is_empty());
    }

    #[test]
    fn pick_server_fills_host() {
        let mut s = ConnectScreen::default();
        s.on_discovered(vec![sample_server()], false);
        s.handle_key(KeyAction::Down);
        assert!(s.server_input.contains("my-mac"));
    }

    #[test]
    fn typing_code_and_submit() {
        let mut s = ConnectScreen {
            server_input: "my-mac:7878".into(),
            ..ConnectScreen::default()
        };
        for c in "K7QX92MF".chars() {
            s.focus = Field::Code;
            s.handle_key(KeyAction::Char(c));
        }
        assert!(s.ready_to_submit());
        assert_eq!(s.handle_key(KeyAction::Submit), ConnectAction::Submit);
    }

    #[test]
    fn quit() {
        let mut s = ConnectScreen::default();
        assert_eq!(s.handle_key(KeyAction::Quit), ConnectAction::Quit);
    }

    #[test]
    fn error_display() {
        let mut s = ConnectScreen::default();
        s.set_error("nope".into());
        assert_eq!(s.error.as_deref(), Some("nope"));
    }

    #[test]
    fn diagnostics_toggle() {
        let mut s = ConnectScreen::default();
        assert!(!s.show_diagnostics);
        assert_eq!(
            s.handle_key(KeyAction::ToggleDiagnostics),
            ConnectAction::ToggleDiagnostics
        );
        assert!(s.show_diagnostics);
    }
}
