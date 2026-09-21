//! Tallies the ACP traffic observed during a probe run.
//!
//! Anvil's first job is empirical: connect to a real agent and find out which
//! parts of the ACP vocabulary it actually exercises. The protocol defines a
//! superset of what any single agent emits, so a static reading of the spec
//! cannot tell us whether a given UI surface (a plan panel, a permission
//! dialog, a diff view) will ever receive traffic. This recorder answers that
//! by counting what arrives.

use std::collections::BTreeMap;

/// The ACP surfaces Anvil cares about when deciding what UI to build.
///
/// Variants map one-to-one onto the `SessionUpdate` cases plus the client-side
/// requests an agent can initiate. Grouping them here keeps the report stable
/// even as the protocol adds cases we do not handle yet.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Surface {
    UserMessage,
    AgentMessage,
    AgentThought,
    ToolCall,
    ToolCallUpdate,
    Plan,
    AvailableCommands,
    CurrentMode,
    ConfigOption,
    SessionInfo,
    Usage,
    PermissionRequest,
    /// A `SessionUpdate` case the SDK knows about but this build does not
    /// classify. Carries the debug-rendered discriminant so unexpected traffic
    /// shows up in the report instead of being silently dropped.
    Unclassified(String),
}

impl Surface {
    /// Every surface Anvil expects to render, in the order the report lists
    /// them. Reporting the full set — including surfaces a run never saw — is
    /// what makes a probe result readable: a zero count means "this agent did
    /// not exercise it here", which is different from "this does not exist".
    pub fn all() -> [Surface; 12] {
        [
            Surface::UserMessage,
            Surface::AgentMessage,
            Surface::AgentThought,
            Surface::ToolCall,
            Surface::ToolCallUpdate,
            Surface::Plan,
            Surface::PermissionRequest,
            Surface::AvailableCommands,
            Surface::CurrentMode,
            Surface::ConfigOption,
            Surface::SessionInfo,
            Surface::Usage,
        ]
    }

    /// Human-readable label used in the report.
    pub fn label(&self) -> &str {
        match self {
            Surface::UserMessage => "user_message_chunk",
            Surface::AgentMessage => "agent_message_chunk",
            Surface::AgentThought => "agent_thought_chunk",
            Surface::ToolCall => "tool_call",
            Surface::ToolCallUpdate => "tool_call_update",
            Surface::Plan => "plan",
            Surface::AvailableCommands => "available_commands_update",
            Surface::CurrentMode => "current_mode_update",
            Surface::ConfigOption => "config_option_update",
            Surface::SessionInfo => "session_info_update",
            Surface::Usage => "usage_update",
            Surface::PermissionRequest => "permission_request",
            Surface::Unclassified(name) => name,
        }
    }

    /// The Warp UI surface this ACP traffic would drive, or `None` when Anvil
    /// has no counterpart planned. Recorded alongside the counts so the report
    /// doubles as a build checklist.
    pub fn warp_counterpart(&self) -> Option<&'static str> {
        match self {
            Surface::UserMessage | Surface::AgentMessage => Some("conversation transcript"),
            Surface::AgentThought => Some("reasoning block"),
            Surface::ToolCall | Surface::ToolCallUpdate => Some("tool call block / diff / terminal"),
            Surface::Plan => Some("plan panel"),
            Surface::AvailableCommands => Some("slash command menu"),
            Surface::CurrentMode => Some("mode indicator"),
            Surface::ConfigOption => Some("model / config selector"),
            Surface::SessionInfo => Some("conversation title"),
            Surface::Usage => Some("context + cost indicator"),
            Surface::PermissionRequest => Some("permission dialog"),
            Surface::Unclassified(_) => None,
        }
    }
}

/// Counts of each surface seen during one probe run.
#[derive(Debug, Default)]
pub struct Recorder {
    /// How the agent identified itself at initialize. A report is only
    /// meaningful next to the harness that produced it — different harnesses
    /// exercise different surfaces for the same prompt.
    agent: Option<String>,
    counts: BTreeMap<Surface, usize>,
    /// Tool kinds reported by the agent, e.g. `read`, `edit`, `execute`.
    /// Recorded separately because a single `tool_call` surface can drive very
    /// different UI depending on its kind.
    tool_kinds: BTreeMap<String, usize>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_agent(&mut self, agent: impl Into<String>) {
        self.agent = Some(agent.into());
    }

    pub fn record(&mut self, surface: Surface) {
        *self.counts.entry(surface).or_insert(0) += 1;
    }

    pub fn record_tool_kind(&mut self, kind: impl Into<String>) {
        *self.tool_kinds.entry(kind.into()).or_insert(0) += 1;
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    /// Renders the observed traffic as a report.
    ///
    /// Lists every expected surface, not only the ones that appeared, so a
    /// reader can tell an unexercised surface from a missing one. Written to
    /// stderr so a caller can still pipe the agent's actual answer on stdout
    /// without the report contaminating it.
    pub fn report(&self) -> String {
        let mut out = String::new();
        match &self.agent {
            Some(agent) => out.push_str(&format!("\n─── ACP surfaces · {agent} ───\n")),
            None => out.push_str("\n─── ACP surfaces ───\n"),
        }

        // Surfaces outside the expected set only appear once seen, so collect
        // them separately rather than reserving rows for names we cannot know.
        let unexpected: Vec<_> = self
            .counts
            .keys()
            .filter(|surface| matches!(surface, Surface::Unclassified(_)))
            .cloned()
            .collect();

        let rows: Vec<_> = Surface::all().into_iter().chain(unexpected).collect();

        let width = rows
            .iter()
            .map(|s| s.label().len())
            .max()
            .unwrap_or(0)
            .max("surface".len());

        out.push_str(&format!(
            "{:<width$}  {:>5}  {}\n",
            "surface",
            "count",
            "anvil ui surface",
            width = width
        ));

        for surface in &rows {
            let count = self.counts.get(surface).copied().unwrap_or(0);
            let counterpart = surface.warp_counterpart().unwrap_or("— unmapped —");
            // A dash reads as "nothing here" more clearly than a zero, which
            // invites being misread as a measurement.
            let rendered = if count == 0 {
                "—".to_string()
            } else {
                count.to_string()
            };
            out.push_str(&format!(
                "{:<width$}  {:>5}  {}\n",
                surface.label(),
                rendered,
                counterpart,
                width = width
            ));
        }

        if self.counts.is_empty() {
            out.push_str("\n(the agent sent no session updates)\n");
            return out;
        }

        if !self.tool_kinds.is_empty() {
            out.push_str("\n─── tool kinds ───\n");
            for (kind, count) in &self.tool_kinds {
                out.push_str(&format!("{kind:<12}  {count:>5}\n"));
            }
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_accumulate_per_surface() {
        let mut recorder = Recorder::new();
        recorder.record(Surface::ToolCall);
        recorder.record(Surface::ToolCall);
        recorder.record(Surface::Plan);

        assert_eq!(recorder.counts[&Surface::ToolCall], 2);
        assert_eq!(recorder.counts[&Surface::Plan], 1);
    }

    #[test]
    fn report_flags_surfaces_without_a_ui_counterpart() {
        let mut recorder = Recorder::new();
        recorder.record(Surface::Unclassified("mystery_update".into()));

        let report = recorder.report();
        assert!(report.contains("mystery_update"));
        assert!(report.contains("— unmapped —"));
    }

    #[test]
    fn empty_run_reports_no_updates_rather_than_an_empty_table() {
        let recorder = Recorder::new();
        assert!(recorder.is_empty());
        assert!(recorder.report().contains("no session updates"));
    }

    #[test]
    fn unexercised_surfaces_are_listed_with_a_dash_not_omitted() {
        let mut recorder = Recorder::new();
        recorder.record(Surface::AgentMessage);

        let report = recorder.report();
        // The plan surface never fired, but a reader still needs to see that
        // it was looked for.
        assert!(report.contains("plan"));
        assert!(report.contains("—"));
    }

    #[test]
    fn report_names_the_agent_that_produced_it() {
        let mut recorder = Recorder::new();
        recorder.set_agent("codex-acp 1.12.0");
        recorder.record(Surface::AgentMessage);

        assert!(recorder.report().contains("codex-acp 1.12.0"));
    }

    #[test]
    fn tool_kinds_are_tallied_separately_from_surfaces() {
        let mut recorder = Recorder::new();
        recorder.record(Surface::ToolCall);
        recorder.record_tool_kind("read");
        recorder.record_tool_kind("read");
        recorder.record_tool_kind("edit");

        let report = recorder.report();
        assert!(report.contains("tool kinds"));
        assert!(report.contains("read"));
        assert!(report.contains("edit"));
    }
}
