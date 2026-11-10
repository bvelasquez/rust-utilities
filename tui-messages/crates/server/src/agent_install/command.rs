//! External command execution with a testable seam.

use std::sync::{Arc, Mutex};

/// Result of an external command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs shell commands (launchctl, codesign, etc.).
pub trait CommandRunner: Send + Sync {
    fn output(&self, program: &str, args: &[&str]) -> CommandOutput;
}

/// Default runner: `std::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealCommandRunner;

impl CommandRunner for RealCommandRunner {
    fn output(&self, program: &str, args: &[&str]) -> CommandOutput {
        let out = std::process::Command::new(program).args(args).output();
        match out {
            Ok(o) => CommandOutput {
                success: o.status.success(),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            },
            Err(e) => CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: e.to_string(),
            },
        }
    }
}

/// Recorded invocation for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Fake runner that records calls and returns canned output.
#[derive(Debug, Clone)]
pub struct FakeCommandRunner {
    pub calls: Arc<Mutex<Vec<RecordedCommand>>>,
    pub responses: Arc<Mutex<Vec<CommandOutput>>>,
}

impl FakeCommandRunner {
    pub fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn push_response(&self, out: CommandOutput) {
        if let Ok(mut r) = self.responses.lock() {
            r.push(out);
        }
    }

    pub fn recorded(&self) -> Vec<RecordedCommand> {
        self.calls.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Default for FakeCommandRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRunner for FakeCommandRunner {
    fn output(&self, program: &str, args: &[&str]) -> CommandOutput {
        if let Ok(mut c) = self.calls.lock() {
            c.push(RecordedCommand {
                program: program.to_string(),
                args: args.iter().map(|s| (*s).to_string()).collect(),
            });
        }
        if let Ok(mut r) = self.responses.lock() {
            if !r.is_empty() {
                return r.remove(0);
            }
        }
        CommandOutput {
            success: true,
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}
