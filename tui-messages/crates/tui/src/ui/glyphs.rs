//! Unicode vs ASCII status glyphs.

#[derive(Debug, Clone, Copy)]
pub struct Glyphs {
    pub unicode: bool,
}

impl Glyphs {
    pub fn new(unicode: bool) -> Self {
        Self { unicode }
    }

    pub fn online(&self) -> &'static str {
        if self.unicode {
            "●"
        } else {
            "*"
        }
    }

    pub fn connecting(&self) -> &'static str {
        if self.unicode {
            "◌"
        } else {
            "o"
        }
    }

    pub fn reconnecting(&self) -> &'static str {
        if self.unicode {
            "↻"
        } else {
            "R"
        }
    }

    pub fn offline(&self) -> &'static str {
        if self.unicode {
            "✖"
        } else {
            "X"
        }
    }

    pub fn sent(&self) -> &'static str {
        if self.unicode {
            "✓"
        } else {
            "v"
        }
    }

    pub fn delivered(&self) -> &'static str {
        if self.unicode {
            "✓✓"
        } else {
            "vv"
        }
    }

    pub fn read(&self) -> &'static str {
        if self.unicode {
            "Read"
        } else {
            "read"
        }
    }

    pub fn failed(&self) -> &'static str {
        if self.unicode {
            "⚠"
        } else {
            "!"
        }
    }

    pub fn group(&self) -> &'static str {
        if self.unicode {
            "👥"
        } else {
            "#"
        }
    }

    pub fn favorite(&self) -> &'static str {
        if self.unicode {
            "★"
        } else {
            "*"
        }
    }

    pub fn scroll_up(&self) -> &'static str {
        if self.unicode {
            "↑"
        } else {
            "^"
        }
    }
}
