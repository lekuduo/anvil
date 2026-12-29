use std::time::Duration;

use super::*;

/// Waits up to `limit` for the next event that `wanted` accepts, skipping the rest.
async fn next_event_within(
    limit: Duration,
    events: &mut UnboundedReceiver<SessionEvent>,
    wanted: impl Fn(&SessionEvent) -> bool,
) -> Option<SessionEvent> {
    tokio::time::timeout(limit, async {
        while let Some(event) = events.recv().await {
            if wanted(&event) {
                return Some(event);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

async fn next_event(
    events: &mut UnboundedReceiver<SessionEvent>,
    wanted: impl Fn(&SessionEvent) -> bool,
) -> Option<SessionEvent> {
    next_event_within(Duration::from_secs(10), events, wanted).await
}

fn says(event: &SessionEvent, text: &str) -> bool {
    matches!(event, SessionEvent::Actions(actions) if format!("{actions:?}").contains(text))
}

/// Starts one of the fake agents in `testdata` and sends it a prompt.
fn start_fake_agent(script: &str) -> (Session, UnboundedReceiver<SessionEvent>) {
    let agent = format!("{}/src/testdata/{script}", env!("CARGO_MANIFEST_DIR"));
    let (session, events) = Session::start(
        &shell_words::join(["python3", "-I", &agent]),
        &[],
        std::env::temp_dir(),
        TaskId("task".to_owned()),
        None,
    )
    .expect("the fake agent starts");
    session
        .send(SessionCommand::Prompt {
            text: "go".to_owned(),
            attachments: Vec::new(),
        })
        .expect("the prompt is sent");
    (session, events)
}

fn waiter() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime to wait on")
}

// Plain tests with a runtime of their own: the session owns a runtime too, which cannot be
// dropped from inside another's async context.

#[test]
fn the_agent_is_still_heard_while_a_permission_dialog_waits() {
    let (session, mut events) = start_fake_agent("asks_then_talks.py");
    waiter().block_on(async {
        let asked = next_event(&mut events, |event| {
            matches!(event, SessionEvent::PermissionRequested { .. })
        })
        .await;
        let Some(SessionEvent::PermissionRequested { question_id, .. }) = asked else {
            panic!("the agent asks for permission");
        };

        // Not answered yet: what the agent says meanwhile has to come through anyway.
        let said_more = next_event(&mut events, |event| says(event, "still here")).await;
        assert!(
            said_more.is_some(),
            "output sent while the dialog waits is held back"
        );

        session
            .send(SessionCommand::AnswerPermission {
                question_id,
                chosen_index: 0,
            })
            .expect("the answer is sent");
        let ended = next_event(&mut events, |event| {
            matches!(event, SessionEvent::TurnEnded)
        })
        .await;
        assert!(ended.is_some(), "the turn ends once the dialog is answered");
    });
}

#[test]
fn the_agent_is_still_heard_while_it_waits_on_a_command() {
    let (_session, mut events) = start_fake_agent("waits_on_a_command.py");
    waiter().block_on(async {
        // The command takes five seconds; output sent meanwhile must not wait for it.
        let said_more = next_event_within(Duration::from_secs(3), &mut events, |event| {
            says(event, "still here")
        })
        .await;
        assert!(
            said_more.is_some(),
            "output sent while a command runs is held back"
        );

        let ended = next_event(&mut events, |event| {
            matches!(event, SessionEvent::TurnEnded)
        })
        .await;
        assert!(ended.is_some(), "the turn ends once the command does");
    });
}

#[test]
fn a_setting_changed_while_the_agent_works_reaches_it_at_once() {
    let (session, mut events) = start_fake_agent("works_until_reconfigured.py");
    waiter().block_on(async {
        let started = next_event(&mut events, |event| {
            matches!(event, SessionEvent::Started { .. })
        })
        .await;
        assert!(started.is_some(), "the session starts");

        session
            .send(SessionCommand::SetSetting {
                id: "effort".to_owned(),
                value: "high".to_owned(),
            })
            .expect("the setting is sent");

        // The agent ends its turn as it makes the change, so either can be heard of first.
        let (mut changed, mut ended) = (false, false);
        while !(changed && ended) {
            match next_event(&mut events, |_| true).await {
                Some(SessionEvent::SettingsAvailable { settings }) => {
                    changed |= settings
                        .iter()
                        .any(|setting| setting.current_value == "high");
                }
                Some(SessionEvent::TurnEnded) => ended = true,
                Some(_) => {}
                None => panic!("the change waits for the turn to end"),
            }
        }
    });
}
