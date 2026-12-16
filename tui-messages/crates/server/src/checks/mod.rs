//! Doctor checks and daemon health.

pub mod health;
pub(crate) mod http;
pub(crate) mod list;
pub(crate) mod output;

pub use health::{
    ingest_is_live, is_fresh, read as read_health, spawn_writer, HealthFile, HealthWriter,
    ProbeResult, SharedAutomation,
};
pub(crate) use http::http_get;
pub(crate) use list::{run_checks, CheckContext, CheckStatus};
use output::print_check;

use crate::config::{default_data_dir, DEFAULT_SERVER_PORT};

pub async fn run_doctor(json: bool) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    let port =
        crate::agent_install::plist_args_port(&crate::agent_install::launch_agent_plist_path())
            .unwrap_or(DEFAULT_SERVER_PORT);
    let runner = crate::agent_install::RealCommandRunner;
    let ctx = CheckContext {
        runner: &runner,
        data_dir: &data_dir,
        port,
    };
    let items = run_checks(&ctx).await;
    let any_fail = items.iter().any(|i| i.status == CheckStatus::Fail);
    if json {
        println!("{}", serde_json::to_string(&items)?);
    } else {
        for item in &items {
            print_check(item);
        }
    }
    if any_fail {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::list::CheckStatus;
    use super::*;

    #[test]
    fn doctor_exit_on_fail() {
        let items = [list::CheckItem {
            name: "x".into(),
            status: CheckStatus::Fail,
            detail: "bad".into(),
            fix: None,
        }];
        assert!(items.iter().any(|i| i.status == CheckStatus::Fail));
    }
}
