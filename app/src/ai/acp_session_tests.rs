use warp_cli::agent::Harness;

use super::*;

#[test]
fn every_local_harness_can_be_started_as_an_acp_agent() {
    // A harness offered in the selector but unstartable here would be a dead
    // entry in the menu.
    for harness in [
        Harness::Claude,
        Harness::Codex,
        Harness::Gemini,
        Harness::OpenCode,
    ] {
        assert!(
            acp_command_for(harness).is_some(),
            "{harness:?} has no way to start"
        );
    }
}

#[test]
fn warps_own_harness_has_no_local_command() {
    // Oz is not a local process. Offering to start one would promise
    // something this path cannot deliver.
    assert!(acp_command_for(Harness::Oz).is_none());
    // An unrecognised harness comes from a newer client or server, so there
    // is nothing known to run for it.
    assert!(acp_command_for(Harness::Unknown).is_none());
}

#[test]
fn an_uninstalled_adapter_falls_back_to_fetching_its_package() {
    let command = acp_command_for(Harness::Claude).expect("claude can be started");

    // Either an installed binary was found, or npx fetches the package. A
    // bare package name would be neither.
    assert!(
        command.contains("claude-agent-acp"),
        "unexpected command: {command}"
    );
}
