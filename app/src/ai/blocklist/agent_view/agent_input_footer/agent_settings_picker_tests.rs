use super::*;

fn choice(value: &str, name: &str) -> AgentSettingChoice {
    AgentSettingChoice {
        value: value.to_owned(),
        name: name.to_owned(),
        description: None,
    }
}

#[test]
fn a_model_and_how_hard_it_thinks_share_a_card() {
    assert_eq!(
        AgentSettingsKind::for_category("model"),
        Some(AgentSettingsKind::Model)
    );
    assert_eq!(
        AgentSettingsKind::for_category("thought_level"),
        Some(AgentSettingsKind::Model)
    );
    assert_eq!(
        AgentSettingsKind::for_category("mode"),
        Some(AgentSettingsKind::Permissions)
    );
    assert_eq!(AgentSettingsKind::for_category("speed"), None);
}

#[test]
fn only_known_levels_of_thinking_are_renamed() {
    assert_eq!(choice_label(EFFORT, &choice("xhigh", "Xhigh")), "极高");
    assert_eq!(
        choice_label(EFFORT, &choice("persistent", "Persistent")),
        "Persistent"
    );
    assert_eq!(choice_label(MODEL, &choice("low", "Low")), "Low");
}

#[test]
fn a_card_stands_level_with_the_row_it_belongs_to_without_reaching_lower() {
    let models = card_height(12);
    let efforts = card_height(6);

    // Level with the first row, both cards start at the same height.
    assert_eq!(raise_beside(models, efforts, 0.), models - efforts);
    assert_eq!(
        raise_beside(models, efforts, 2. * ROW_HEIGHT),
        models - efforts - 2. * ROW_HEIGHT
    );
    // Too far down to fit beside its row, it stands on the same line instead.
    assert_eq!(raise_beside(models, efforts, 11. * ROW_HEIGHT), 0.);
    // Taller than the card beside it.
    assert_eq!(raise_beside(efforts, models, 0.), 0.);
}
