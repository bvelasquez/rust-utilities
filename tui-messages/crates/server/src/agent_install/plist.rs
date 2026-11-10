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

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>Label</key>
\t<string>{label_s}</string>
\t<key>ProgramArguments</key>
\t<array>
{arg_xml}\t</array>
\t<key>RunAtLoad</key>
\t<true/>
\t<key>KeepAlive</key>
\t<true/>
\t<key>ThrottleInterval</key>
\t<integer>10</integer>
\t<key>ProcessType</key>
\t<string>Background</string>
\t<key>StandardOutPath</key>
\t<string>{log_s}</string>
\t<key>StandardErrorPath</key>
\t<string>{log_s}</string>
\t<key>EnvironmentVariables</key>
\t<dict>
\t\t<key>PATH</key>
\t\t<string>{path_s}</string>
\t</dict>
</dict>
</plist>
"#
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
    }
}
