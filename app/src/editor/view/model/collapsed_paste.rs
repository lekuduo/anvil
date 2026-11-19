use std::ops::Range;

use string_offset::CharOffset;
use warpui::{AppContext, ModelAsRef, ModelContext};

use super::{EditorModel, ToCharOffset};

pub(crate) struct PastedTextSummary {
    pub(crate) index: usize,
    pub(crate) character_count: usize,
    pub(crate) line_count: u32,
}

fn is_long_paste(text: &str) -> bool {
    let mut lines = 1;
    text.chars().enumerate().any(|(index, character)| {
        if character == '\n' {
            lines += 1;
        }
        index >= 2_000 || lines > 8
    })
}

impl EditorModel {
    pub fn insert_paste(&mut self, text: &str, collapse: bool, ctx: &mut ModelContext<Self>) {
        if self.text_insertion_would_exceed_max_buffer_len(text, ctx)
            || self.text_is_invalid_input_type(text)
        {
            return;
        }
        self.insert(text, None, ctx);
        if !collapse || !is_long_paste(text) {
            return;
        }

        let buffer = self.buffer(ctx);
        let length = text.chars().count();
        let ranges = self
            .selections(ctx)
            .iter()
            .map(|selection| {
                let end = selection.head().to_char_offset(buffer).unwrap();
                let start = CharOffset::from(end.as_usize() - length);
                buffer.anchor_after(start).unwrap()..buffer.anchor_before(end).unwrap()
            })
            .collect::<Vec<_>>();
        self.collapsed_paste_ranges.extend(ranges);
    }

    #[cfg(test)]
    pub fn has_collapsed_paste(&self, ctx: &AppContext) -> bool {
        !self.active_collapsed_paste_ranges(ctx).is_empty()
    }

    pub fn expand_pasted_text(&mut self, ctx: &mut ModelContext<Self>) {
        let ranges = self.active_collapsed_paste_ranges(ctx);
        self.collapsed_paste_ranges.clear();
        if !ranges.is_empty() {
            self.display_map_handle().update(ctx, |map, ctx| {
                map.unfold(ranges, ctx).unwrap();
            });
        }
    }

    pub(crate) fn pasted_text_summaries(&self, ctx: &AppContext) -> Vec<PastedTextSummary> {
        let buffer = self.buffer(ctx);
        self.collapsed_paste_ranges
            .iter()
            .enumerate()
            .filter_map(|(index, range)| {
                let start = range.start.to_char_offset(buffer).ok()?;
                let end = range.end.to_char_offset(buffer).ok()?;
                (start < end).then(|| PastedTextSummary {
                    index,
                    character_count: end.as_usize() - start.as_usize(),
                    line_count: buffer.text_summary_for_range(start..end).lines.row + 1,
                })
            })
            .collect()
    }

    pub(crate) fn pasted_text(&self, index: usize, ctx: &AppContext) -> Option<String> {
        let buffer = self.buffer(ctx);
        let range = self.collapsed_paste_ranges.get(index)?;
        let start = range.start.to_char_offset(buffer).ok()?;
        let end = range.end.to_char_offset(buffer).ok()?;
        (start < end).then(|| {
            buffer
                .chars_at(start)
                .unwrap()
                .take(end.as_usize() - start.as_usize())
                .collect()
        })
    }

    pub(crate) fn remove_pasted_text(&mut self, index: usize, ctx: &mut ModelContext<Self>) {
        let buffer = self.buffer(ctx);
        let Some(range) = self.collapsed_paste_ranges.get(index) else {
            return;
        };
        let Ok(start) = range.start.to_char_offset(buffer) else {
            return;
        };
        let Ok(end) = range.end.to_char_offset(buffer) else {
            return;
        };
        if start >= end {
            return;
        }
        self.buffer_handle().update(ctx, |buffer, ctx| {
            buffer.edit([start..end], "", ctx).unwrap();
        });
    }

    pub(super) fn pasted_text_edit_range(
        &self,
        mut range: Range<CharOffset>,
        ctx: &AppContext,
    ) -> Range<CharOffset> {
        let pastes = self.active_collapsed_paste_ranges(ctx);
        if range.is_empty() {
            if let Some(paste) = pastes
                .iter()
                .find(|paste| paste.start < range.start && range.start < paste.end)
            {
                return paste.end..paste.end;
            }
        } else {
            for paste in pastes {
                if paste.start < range.end && range.start < paste.end {
                    range.start = range.start.min(paste.start);
                    range.end = range.end.max(paste.end);
                }
            }
        }
        range
    }

    pub(super) fn active_collapsed_paste_ranges<C: ModelAsRef>(
        &self,
        ctx: &C,
    ) -> Vec<Range<CharOffset>> {
        let buffer = self.buffer(ctx);
        self.collapsed_paste_ranges
            .iter()
            .filter_map(|range| {
                let start = range.start.to_char_offset(buffer).ok()?;
                let end = range.end.to_char_offset(buffer).ok()?;
                (start < end).then_some(start..end)
            })
            .collect()
    }

    pub(super) fn restore_collapsed_pastes(
        &mut self,
        ranges: Vec<Range<CharOffset>>,
        ctx: &mut ModelContext<Self>,
    ) {
        let buffer = self.buffer(ctx);
        self.collapsed_paste_ranges = ranges
            .into_iter()
            .filter_map(|range| {
                Some(buffer.anchor_after(range.start).ok()?..buffer.anchor_before(range.end).ok()?)
            })
            .collect();
        self.refresh_collapsed_pastes(ctx);
    }

    // Buffer events reach the display map before this model, so its transforms are up to date.
    // Anchors also retain the collapsed display when a paste is undone and redone.
    pub(super) fn refresh_collapsed_pastes(&mut self, ctx: &mut ModelContext<Self>) {
        let ranges = self.active_collapsed_paste_ranges(ctx);
        if !ranges.is_empty() {
            self.display_map_handle().update(ctx, |map, ctx| {
                map.unfold(ranges.clone(), ctx).unwrap();
                map.fold(ranges, ctx).unwrap();
            });
        }
    }
}

#[cfg(test)]
#[path = "collapsed_paste_tests.rs"]
mod tests;
