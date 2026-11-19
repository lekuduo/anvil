use string_offset::CharOffset;
use warpui::{App, ModelContext};

use super::{EditorModel, is_long_paste};
use crate::editor::view::model::{Edits, UpdateBufferOption};
use crate::editor::{EditOrigin, PlainTextEditorViewAction, ValidInputType};

fn paste(model: &mut EditorModel, text: &str, ctx: &mut ModelContext<EditorModel>) {
    model.edit(
        ctx,
        Edits::new().with_update_buffer(
            PlainTextEditorViewAction::Paste,
            EditOrigin::UserInitiated,
            |model, ctx| model.insert_paste(text, true, ctx),
        ),
    );
}

#[test]
fn collapse_threshold_bounds_lines_and_unicode_characters() {
    assert!(!is_long_paste(&"中".repeat(2_000)));
    assert!(is_long_paste(&"中".repeat(2_001)));
    assert!(!is_long_paste("1\n2\n3\n4\n5\n6\n7\n8"));
    assert!(is_long_paste("1\n2\n3\n4\n5\n6\n7\n8\n9"));
}

#[test]
fn long_paste_preserves_full_buffer_with_bounded_display() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "你好 🌏\n".repeat(10_000);

        model.update(&mut app, |model, ctx| paste(model, &text, ctx));

        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), text);
            assert_eq!(model.displayed_text(ctx), "…");
            assert!(model.has_collapsed_paste(ctx));
        });
        model.update(&mut app, |model, ctx| model.expand_pasted_text(ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), text);
            assert!(!model.has_collapsed_paste(ctx));
        });
    });
}

#[test]
fn collapsed_paste_replaces_selection_and_keeps_surrounding_text_editable() {
    App::test((), |mut app| async move {
        let model = app
            .add_model(|ctx| EditorModel::new("前删后".into(), 4, None, ValidInputType::All, ctx));
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_change_selections(|model, ctx| {
                    model
                        .select_ranges_by_offset([CharOffset::from(1)..CharOffset::from(2)], ctx)
                        .unwrap();
                }),
            );
        });
        let text = "内容\n".repeat(10);

        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| paste(model, "继续", ctx));

        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), format!("前{text}继续后"));
            assert_eq!(model.displayed_text(ctx), "前…继续后");
        });
    });
}

#[test]
fn typing_after_a_long_paste_keeps_the_paste_collapsed() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "长文本\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::from_inserted_str("继续说明"),
                    EditOrigin::UserTyped,
                    |model, ctx| model.insert("继续说明", None, ctx),
                ),
            );
        });

        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), format!("{text}继续说明"));
            assert_eq!(model.displayed_text(ctx), "…继续说明");
            assert_eq!(model.pasted_text(0, ctx), Some(text));
        });
    });
}

#[test]
fn ime_composition_after_a_long_paste_preserves_the_attachment() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "长文本\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer_options(
                    PlainTextEditorViewAction::UpdateMarkedText,
                    EditOrigin::UserTyped,
                    UpdateBufferOption::IsEphemeral,
                    |model, ctx| model.update_marked_text("ni", None, &(2..2), ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), "…ni");
            assert_eq!(model.pasted_text(0, ctx), Some(text.clone()));
        });
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer_options(
                    PlainTextEditorViewAction::UpdateMarkedText,
                    EditOrigin::UserTyped,
                    UpdateBufferOption::IsEphemeral,
                    |model, ctx| model.update_marked_text("nihao", None, &(5..5), ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), "…nihao")
        });
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::UpdateMarkedText,
                    EditOrigin::UserTyped,
                    |model, ctx| model.clear_marked_text_and_commit("你好", ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), format!("{text}你好"));
            assert_eq!(model.displayed_text(ctx), "…你好");
            assert_eq!(model.pasted_text(0, ctx), Some(text));
        });
    });
}

#[test]
fn paste_cards_preview_and_remove_only_their_own_text() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let first = "第一段\n".repeat(10);
        let second = "第二段\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &first, ctx));
        model.update(&mut app, |model, ctx| paste(model, "继续说明", ctx));
        model.update(&mut app, |model, ctx| paste(model, &second, ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.pasted_text(0, ctx), Some(first));
            assert_eq!(model.pasted_text(1, ctx), Some(second.clone()));
            let summaries = model.pasted_text_summaries(ctx);
            assert_eq!(summaries.len(), 2);
            assert_eq!(summaries[0].character_count, 40);
            assert_eq!(summaries[0].line_count, 11);
        });
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::Delete,
                    EditOrigin::UserInitiated,
                    |model, ctx| model.remove_pasted_text(0, ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), format!("继续说明{second}"));
            assert_eq!(model.displayed_text(ctx), "继续说明…");
            assert_eq!(model.pasted_text_summaries(ctx).len(), 1);
            assert_eq!(model.pasted_text(0, ctx), None);
            assert_eq!(model.pasted_text(1, ctx), Some(second));
        });
    });
}

#[test]
fn removing_a_paste_card_can_be_undone() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "长文本\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::Delete,
                    EditOrigin::UserInitiated,
                    |model, ctx| model.remove_pasted_text(0, ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), "");
            assert!(model.pasted_text_summaries(ctx).is_empty());
        });
        model.update(&mut app, |model, ctx| model.undo(ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), text);
            assert_eq!(model.displayed_text(ctx), "…");
            assert_eq!(model.pasted_text_summaries(ctx).len(), 1);
        });
    });
}

#[test]
fn backspace_removes_the_paste_as_a_whole_after_the_typed_suffix() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "长文本\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| paste(model, "补充", ctx));
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::Backspace,
                    EditOrigin::UserInitiated,
                    |model, ctx| model.backspace(ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), "…补");
            assert_eq!(model.pasted_text(0, ctx), Some(text));
        });
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::Backspace,
                    EditOrigin::UserInitiated,
                    |model, ctx| model.backspace(ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), "…")
        });
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::Backspace,
                    EditOrigin::UserInitiated,
                    |model, ctx| model.backspace(ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), "");
            assert!(model.pasted_text_summaries(ctx).is_empty());
        });
    });
}

#[test]
fn delete_at_a_paste_boundary_preserves_the_typed_suffix() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "长文本\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| paste(model, "继续说明", ctx));
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new()
                    .with_change_selections(|model, ctx| {
                        model
                            .select_ranges_by_offset(
                                [CharOffset::from(0)..CharOffset::from(0)],
                                ctx,
                            )
                            .unwrap();
                    })
                    .with_update_buffer(
                        PlainTextEditorViewAction::Delete,
                        EditOrigin::UserInitiated,
                        |model, ctx| model.delete(ctx),
                    ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), "继续说明");
            assert_eq!(model.displayed_text(ctx), "继续说明");
            assert!(model.pasted_text_summaries(ctx).is_empty());
        });
    });
}

#[test]
fn undo_and_redo_preserve_collapsed_paste() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "一行\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));

        model.update(&mut app, |model, ctx| model.undo(ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), "");
            assert_eq!(model.displayed_text(ctx), "");
            assert!(!model.has_collapsed_paste(ctx));
        });
        model.update(&mut app, |model, ctx| model.redo(ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), text);
            assert_eq!(model.displayed_text(ctx), "…");
            assert!(model.has_collapsed_paste(ctx));
        });
    });
}

#[test]
fn multiple_pastes_and_clear_keep_full_buffer_consistent() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "段落\n".repeat(10);
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.update(&mut app, |model, ctx| paste(model, " 分隔 ", ctx));
        model.update(&mut app, |model, ctx| paste(model, &text, ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), "… 分隔 …");
            assert_eq!(model.buffer_text(ctx), format!("{text} 分隔 {text}"));
        });

        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_change_selections(|model, ctx| {
                    model
                        .select_ranges_by_offset([CharOffset::from(0)..model.buffer_len(ctx)], ctx)
                        .unwrap();
                }),
            );
        });
        model.update(&mut app, |model, ctx| paste(model, "短文本", ctx));
        model.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), "短文本");
            assert_eq!(model.displayed_text(ctx), "短文本");
            assert!(!model.has_collapsed_paste(ctx));
        });
    });
}

#[test]
fn shell_pastes_and_rejected_pastes_are_not_collapsed() {
    App::test((), |mut app| async move {
        let model =
            app.add_model(|ctx| EditorModel::new("".into(), 4, None, ValidInputType::All, ctx));
        let text = "a".repeat(2_001);
        model.update(&mut app, |model, ctx| {
            model.edit(
                ctx,
                Edits::new().with_update_buffer(
                    PlainTextEditorViewAction::Paste,
                    EditOrigin::UserInitiated,
                    |model, ctx| model.insert_paste(&text, false, ctx),
                ),
            );
        });
        model.read(&app, |model, ctx| {
            assert_eq!(model.displayed_text(ctx), text);
            assert!(!model.has_collapsed_paste(ctx));
        });

        let limited = app
            .add_model(|ctx| EditorModel::new("短".into(), 4, Some(10), ValidInputType::All, ctx));
        limited.update(&mut app, |model, ctx| paste(model, &text, ctx));
        limited.read(&app, |model, ctx| {
            assert_eq!(model.buffer_text(ctx), "短");
            assert_eq!(model.displayed_text(ctx), "短");
            assert!(!model.has_collapsed_paste(ctx));
        });
    });
}
