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
            acp_launch_for(harness).is_some(),
            "{harness:?} has no way to start"
        );
    }
}

#[test]
fn warps_own_harness_has_no_local_command() {
    // Oz is not a local process. Offering to start one would promise
    // something this path cannot deliver.
    assert!(acp_launch_for(Harness::Oz).is_none());
    // An unrecognised harness comes from a newer client or server, so there
    // is nothing known to run for it.
    assert!(acp_launch_for(Harness::Unknown).is_none());
}

#[test]
fn an_uninstalled_adapter_falls_back_to_fetching_its_package() {
    let launch = acp_launch_for(Harness::Claude).expect("claude can be started");
    let command = launch.command;

    // Either an installed binary was found, or npx fetches the package. A
    // bare package name would be neither.
    assert!(
        command.contains("claude-agent-acp"),
        "unexpected command: {command}"
    );
}

#[test]
fn an_installed_agent_is_pointed_at_rather_than_downloaded_again() {
    let launch = acp_launch_for(Harness::Codex).expect("codex can be started");

    // npm puts an adapter's bundled copy first on PATH, so without this the
    // adapter would run a copy the user never installed and never updates.
    let Some(path) = resolve_local_executable("codex") else {
        // Nothing to point at on a machine without codex.
        assert!(launch.env.is_empty());
        return;
    };

    assert_eq!(launch.env, [("CODEX_PATH".to_owned(), path)]);
    // Fetching the adapter should then skip the bundled agent binaries, which
    // are hundreds of megabytes of something already present.
    if launch.command.starts_with("npx") {
        assert!(
            launch.command.contains("--omit=optional"),
            "unexpected command: {}",
            launch.command
        );
    }
}

#[test]
fn a_harness_that_speaks_acp_itself_needs_no_agent_path() {
    // Gemini and OpenCode implement the protocol directly, so there is no
    // second binary to locate.
    for harness in [Harness::Gemini, Harness::OpenCode] {
        let launch = acp_launch_for(harness).expect("harness can be started");
        assert!(launch.env.is_empty(), "{harness:?} pointed somewhere");
    }
}
