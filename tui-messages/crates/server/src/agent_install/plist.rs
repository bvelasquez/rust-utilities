//! LaunchAgent plist rendering.

use std::path::Path;

/// XML-escape plist string values.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Render a LaunchAgent plist XML document.
///
/// Indentation uses real tab characters. Do not put `\t` inside a raw string
/// literal — Rust leaves those as the two characters `\` and `t`, which makes
/// `plutil` / `launchctl` reject the file.
pub fn render_plist(
    exe: &Path,
    args: &[String],
    log: &Path,
    label: &str,
    path_env: &str,
) -> String {
    let exe_s = xml_escape(&exe.to_string_lossy());
    let log_s = xml_escape(&log.to_string_lossy());
    let label_s = xml_escape(label);
    let path_s = xml_escape(path_env);

    let mut arg_xml = String::new();
    arg_xml.push_str(&format!("\t\t<string>{exe_s}</string>\n"));
    for a in args {
        arg_xml.push_str(&format!("\t\t<string>{}</string>\n", xml_escape(a)));
    }

    // Normal (non-raw) string so `\t` becomes real tabs.
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
\t<key>Label</key>\n\
\t<string>{label_s}</string>\n\
\t<key>ProgramArguments</key>\n\
\t<array>\n\
{arg_xml}\
\t</array>\n\
\t<key>RunAtLoad</key>\n\
\t<true/>\n\
\t<key>KeepAlive</key>\n\
\t<true/>\n\
\t<key>ThrottleInterval</key>\n\
\t<integer>10</integer>\n\
\t<key>ProcessType</key>\n\
\t<string>Background</string>\n\
\t<key>StandardOutPath</key>\n\
\t<string>{log_s}</string>\n\
\t<key>StandardErrorPath</key>\n\
\t<string>{log_s}</string>\n\
\t<key>EnvironmentVariables</key>\n\
\t<dict>\n\
\t\t<key>PATH</key>\n\
\t\t<string>{path_s}</string>\n\
\t</dict>\n\
</dict>\n\
</plist>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn escapes_special_chars() {
        assert_eq!(xml_escape("a&b"), "a&amp;b");
        assert_eq!(xml_escape("<x>"), "&lt;x&gt;");
        assert_eq!(xml_escape("\"q\""), "&quot;q&quot;");
    }

    #[test]
    fn renders_arguments_and_paths() {
        let exe = PathBuf::from("/home/u/.local/bin/tmd");
        let log = PathBuf::from("/data/tmd.log");
        let xml = render_plist(
            &exe,
            &[
                "serve".to_string(),
                "--port".to_string(),
                "7878".to_string(),
                "--bind".to_string(),
                "127.0.0.1".to_string(),
            ],
            &log,
            "com.test.tmd",
            "/opt/homebrew/bin:/usr/bin",
        );
        assert!(xml.contains("<string>com.test.tmd</string>"));
        assert!(xml.contains("<string>serve</string>"));
        assert!(xml.contains("<string>7878</string>"));
        assert!(xml.contains("<key>KeepAlive</key>"));
        assert!(xml.contains("RunAtLoad"));
        // Must be real tabs, not the two-char sequence `\` `t` (raw-string bug).
        assert!(
            !xml.contains("\\t"),
            "plist must not contain literal \\t escapes"
        );
        assert!(xml.contains('\t'), "plist should indent with real tabs");
        assert!(xml.starts_with("<?xml"));
        // Minimal well-formedness: balanced dict/plist tags, no backslash noise.
        assert_eq!(
            xml.matches("<dict>").count(),
            xml.matches("</dict>").count()
        );
        assert!(xml.contains("</plist>"));
    }
}
