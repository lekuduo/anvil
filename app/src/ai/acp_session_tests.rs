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
        Harness::Antigravity,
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

    // The launch also starts Codex asking the user rather than its automatic
    // reviewer, which cannot answer for it on an adapter-only setup.
    assert_eq!(
        launch.env,
        [
            ("CODEX_PATH".to_owned(), path),
            ("INITIAL_AGENT_MODE".to_owned(), "read-only".to_owned()),
        ]
    );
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
    // Gemini and Antigravity implement the protocol directly, so there is no
    // second binary to locate.
    for harness in [Harness::Gemini, Harness::Antigravity] {
        let launch = acp_launch_for(harness).expect("harness can be started");
        assert!(launch.env.is_empty(), "{harness:?} pointed somewhere");
    }
}

#[test]
fn antigravity_is_started_as_an_acp_server_rather_than_its_terminal_interface() {
    let launch = acp_launch_for(Harness::Antigravity).expect("antigravity can be started");
    let command = shell_words::split(&launch.command).expect("the command can be split");

    let [program, args @ ..] = command.as_slice() else {
        panic!("no command to run");
    };
    assert!(
        program.ends_with("agy") || program.ends_with("antigravity"),
        "unexpected program: {program}"
    );
    assert_eq!(args, ["acp"]);
    assert_eq!(launch.title, "Antigravity");
}

#[test]
fn an_antigravity_session_refused_for_want_of_a_login_says_how_to_log_in() {
    let error = "Authentication required";

    let hint = startup_hint(Harness::Antigravity, error).expect("there is something to do");
    assert!(hint.contains("agy login"), "unexpected hint: {hint}");
    assert_eq!(startup_hint(Harness::Claude, error), None);
}

#[test]
fn an_antigravity_conversation_can_be_picked_up_again_by_name() {
    let name = harness_name(Harness::Antigravity);

    assert_eq!(name, "antigravity");
    assert_eq!(harness_from_name(&name), Some(Harness::Antigravity));
}

#[test]
fn a_conversation_named_after_its_agent_is_named_after_its_first_question() {
    assert_eq!(
        title_from_question("Claude Code", "  \nfix the login bug\nand add a test"),
        Some("fix the login bug".to_owned())
    );
    // A fork keeps saying it is one, whichever agent the source used.
    assert_eq!(
        title_from_question("(Fork) (Fork) Codex", "why is CI red"),
        Some("(Fork) (Fork) why is CI red".to_owned())
    );
}

#[test]
fn a_chosen_title_or_an_agent_command_is_left_alone() {
    assert_eq!(title_from_question("fix the login bug", "next question"), None);
    assert_eq!(title_from_question("(Fork) fix the login bug", "next"), None);
    assert_eq!(title_from_question("Codex", "/compact"), None);
    assert_eq!(title_from_question("Codex", "   "), None);
}

#[test]
fn a_long_question_is_shortened_for_the_title() {
    let question = "a".repeat(100);
    let title = title_from_question("Codex", &question).expect("named after the question");
    assert_eq!(title.chars().count(), QUESTION_TITLE_MAX_CHARS + 1);
    assert!(title.ends_with('…'));
}

#[test]
fn only_pausing_or_clearing_a_goal_is_sent_at_once() {
    assert_eq!(immediate_goal_action("/goal pause"), Some("pause"));
    assert_eq!(immediate_goal_action("  /goal   CLEAR "), Some("clear"));
    // Setting or resuming starts the agent working, which is a turn.
    assert_eq!(immediate_goal_action("/goal resume"), None);
    assert_eq!(immediate_goal_action("/goal pause the deploy work"), None);
    assert_eq!(immediate_goal_action("/goal"), None);
    assert_eq!(immediate_goal_action("pause"), None);
}

#[test]
fn skills_are_told_apart_from_an_agents_own_commands() {
    // Codex names its skills with a `$`.
    assert!(is_skill_command(Harness::Codex, "$imagegen"));
    assert!(!is_skill_command(Harness::Codex, "compact"));
    // Claude Code reports its skills beside its own commands and MCP prompts.
    assert!(is_skill_command(Harness::Claude, "frontend-design"));
    assert!(!is_skill_command(Harness::Claude, "compact"));
    assert!(!is_skill_command(Harness::Claude, "mcp:github:create-issue"));
}
