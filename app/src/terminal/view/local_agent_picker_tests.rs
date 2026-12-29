use warp_cli::agent::Harness;
use warpui::elements::MouseStateHandle;

use super::*;

fn picker(installed: [bool; 3], last: Harness) -> LocalAgentPicker {
    let choices = AGENTS
        .into_iter()
        .zip(installed)
        .map(|((harness, name), installed)| Choice {
            harness,
            name,
            installed,
            mouse_state: MouseStateHandle::default(),
        })
        .collect();
    LocalAgentPicker::with_choices("fix the build".to_owned(), choices, last)
}

#[test]
fn the_agent_picked_last_time_is_selected() {
    assert_eq!(picker([true, true, true], Harness::Codex).selected, 1);
}

#[test]
fn an_agent_since_removed_gives_way_to_one_that_can_answer() {
    assert_eq!(
        picker([false, true, false], Harness::Antigravity).selected,
        1
    );
    assert_eq!(
        picker([false, false, false], Harness::Antigravity).selected,
        0
    );
}

#[test]
fn choosing_an_installed_agent_hands_it_the_prompt() {
    let event = picker([true, true, true], Harness::Claude).event_for(1);

    assert!(matches!(
        event,
        Some(LocalAgentPickerEvent::Chosen { harness: Harness::Codex, prompt })
            if prompt == "fix the build"
    ));
}

#[test]
fn choosing_a_missing_agent_offers_to_install_it() {
    let picker = picker([true, true, false], Harness::Claude);

    assert!(matches!(
        picker.event_for(2),
        Some(LocalAgentPickerEvent::Install { command }) if command.contains("antigravity-cli")
    ));
    assert!(picker.event_for(3).is_none());
}
