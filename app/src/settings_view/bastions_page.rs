//! Settings page for the bastion hosts offered in the new-tab menu.
use warpui::elements::{Container, CrossAxisAlignment, Element, Flex, MouseStateHandle, ParentElement};
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use pathfinder_color::ColorU;
use warpui::{AppContext, Entity, TypedActionView, View, ViewContext, ViewHandle};

use super::SettingsSection;
use super::settings_page::{
    MatchData, PageTitle, PageType, SettingsPageMeta, SettingsPageViewHandle, SettingsWidget,
    render_sub_header,
};
use crate::appearance::Appearance;
use crate::bastion::{self, Bastion};
use crate::ui_components::blended_colors;
use crate::editor::{EditorView, SingleLineEditorOptions, TextOptions};

#[derive(Clone, Debug, PartialEq)]
pub enum BastionsPageAction {
    Edit(usize),
    Delete(usize),
    Disconnect(usize),
    Save,
    Cancel,
    Refresh,
}

/// A listed bastion and what is known about it now.
struct BastionRow {
    bastion: Bastion,
    connected: bool,
    has_password: bool,
    edit_mouse: MouseStateHandle,
    disconnect_mouse: MouseStateHandle,
    delete_mouse: MouseStateHandle,
}

pub struct BastionsPageView {
    page: PageType<Self>,
    rows: Vec<BastionRow>,
    /// The listed bastion the form edits, or `None` when it adds one.
    editing: Option<usize>,
    name_editor: ViewHandle<EditorView>,
    host_editor: ViewHandle<EditorView>,
    port_editor: ViewHandle<EditorView>,
    user_editor: ViewHandle<EditorView>,
    options_editor: ViewHandle<EditorView>,
    password_editor: ViewHandle<EditorView>,
    save_mouse: MouseStateHandle,
    cancel_mouse: MouseStateHandle,
    refresh_mouse: MouseStateHandle,
    message: Option<String>,
}

impl BastionsPageView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let mut view = Self {
            page: PageType::new_uncategorized(
                vec![Box::new(BastionsWidget)],
                Some(PageTitle::new("SSH Hosts")),
            ),
            rows: Vec::new(),
            editing: None,
            name_editor: Self::editor("名称，如 relay00", false, ctx),
            host_editor: Self::editor("地址，如 relay00.example.com", false, ctx),
            port_editor: Self::editor("端口，默认 22", false, ctx),
            user_editor: Self::editor("用户名", false, ctx),
            options_editor: Self::editor("额外 ssh 参数，如 HostKeyAlgorithms=+ssh-rsa", false, ctx),
            password_editor: Self::editor("密码（只填密码，不含动态口令）", true, ctx),
            save_mouse: MouseStateHandle::default(),
            cancel_mouse: MouseStateHandle::default(),
            refresh_mouse: MouseStateHandle::default(),
            message: None,
        };
        view.reload();
        view
    }

    fn editor(placeholder: &str, is_password: bool, ctx: &mut ViewContext<Self>) -> ViewHandle<EditorView> {
        let placeholder = placeholder.to_owned();
        ctx.add_typed_action_view(move |ctx| {
            let options = SingleLineEditorOptions {
                text: TextOptions {
                    font_size_override: Some(13.),
                    ..Default::default()
                },
                is_password,
                ..Default::default()
            };
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text(placeholder, ctx);
            editor
        })
    }

    /// Reads the list and each bastion's connection and password back.
    fn reload(&mut self) {
        self.rows = bastion::load()
            .into_iter()
            .map(|bastion| BastionRow {
                connected: bastion.is_connected(),
                has_password: bastion::has_password(&bastion.account()),
                bastion,
                edit_mouse: MouseStateHandle::default(),
                disconnect_mouse: MouseStateHandle::default(),
                delete_mouse: MouseStateHandle::default(),
            })
            .collect();
    }

    fn set_form(&mut self, bastion: Option<&Bastion>, ctx: &mut ViewContext<Self>) {
        let text = |value: Option<String>| value.unwrap_or_default();
        let fields = [
            (&self.name_editor, text(bastion.map(|b| b.name.clone()))),
            (&self.host_editor, text(bastion.map(|b| b.host.clone()))),
            (&self.port_editor, text(bastion.and_then(|b| b.port).map(|p| p.to_string()))),
            (&self.user_editor, text(bastion.map(|b| b.user.clone()))),
            (&self.options_editor, text(bastion.map(|b| b.ssh_options.join(" ")))),
            (&self.password_editor, String::new()),
        ];
        for (editor, value) in fields {
            editor.update(ctx, |editor, ctx| editor.set_buffer_text(&value, ctx));
        }
    }

    fn field(&self, editor: &ViewHandle<EditorView>, ctx: &AppContext) -> String {
        editor.as_ref(ctx).buffer_text(ctx).trim().to_owned()
    }

    fn save(&mut self, ctx: &mut ViewContext<Self>) {
        let name = self.field(&self.name_editor, ctx);
        let host = self.field(&self.host_editor, ctx);
        let user = self.field(&self.user_editor, ctx);
        if name.is_empty() || host.is_empty() || user.is_empty() {
            self.message = Some("名称、地址和用户名必填".to_owned());
            return;
        }
        let port_text = self.field(&self.port_editor, ctx);
        let port = if port_text.is_empty() {
            None
        } else {
            match port_text.parse::<u16>() {
                Ok(port) => Some(port),
                Err(_) => {
                    self.message = Some(format!("端口不是数字：{port_text}"));
                    return;
                }
            }
        };
        let ssh_options = self
            .field(&self.options_editor, ctx)
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let edited = Bastion {
            name,
            host,
            user,
            port,
            ssh_options,
        };

        let mut bastions: Vec<Bastion> = self.rows.iter().map(|row| row.bastion.clone()).collect();
        let previous = self.editing.and_then(|index| bastions.get(index).cloned());
        match self.editing {
            Some(index) if index < bastions.len() => bastions[index] = edited.clone(),
            _ => bastions.push(edited.clone()),
        }
        if let Err(error) = bastion::save(&bastions) {
            self.message = Some(format!("保存失败：{error}"));
            return;
        }

        let password = self.password_editor.as_ref(ctx).buffer_text(ctx);
        let account = edited.account();
        if !password.is_empty() {
            if let Err(error) = bastion::set_password(&account, &password) {
                self.message = Some(format!("已保存，但密码没能存进钥匙串：{error}"));
                self.finish_edit(ctx);
                return;
            }
        } else if let Some(previous) = previous
            && previous.account() != account
        {
            bastion::move_password(&previous.account(), &account);
        }
        self.message = Some(format!("已保存 {}", edited.name));
        self.finish_edit(ctx);
    }

    fn delete(&mut self, index: usize, ctx: &mut ViewContext<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let removed = row.bastion.clone();
        let bastions: Vec<Bastion> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, row)| row.bastion.clone())
            .collect();
        if let Err(error) = bastion::save(&bastions) {
            self.message = Some(format!("删除失败：{error}"));
            return;
        }
        removed.disconnect();
        if !bastions.iter().any(|b| b.account() == removed.account()) {
            bastion::delete_password(&removed.account());
        }
        self.message = Some(format!("已删除 {}", removed.name));
        self.finish_edit(ctx);
    }

    fn finish_edit(&mut self, ctx: &mut ViewContext<Self>) {
        self.editing = None;
        self.set_form(None, ctx);
        self.reload();
        ctx.notify();
    }
}

impl Entity for BastionsPageView {
    type Event = ();
}

impl TypedActionView for BastionsPageView {
    type Action = BastionsPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            BastionsPageAction::Edit(index) => {
                if let Some(bastion) = self.rows.get(*index).map(|row| row.bastion.clone()) {
                    self.editing = Some(*index);
                    self.message = None;
                    self.set_form(Some(&bastion), ctx);
                }
            }
            BastionsPageAction::Delete(index) => self.delete(*index, ctx),
            BastionsPageAction::Disconnect(index) => {
                if let Some(row) = self.rows.get(*index) {
                    row.bastion.disconnect();
                    self.message = Some(format!("已断开 {}，下次连接需要动态口令", row.bastion.name));
                }
                self.reload();
            }
            BastionsPageAction::Save => self.save(ctx),
            BastionsPageAction::Cancel => {
                self.message = None;
                self.finish_edit(ctx);
            }
            BastionsPageAction::Refresh => {
                self.message = None;
                self.reload();
            }
        }
        ctx.notify();
    }
}

impl View for BastionsPageView {
    fn ui_name() -> &'static str {
        "BastionsSettingsPage"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

impl SettingsPageMeta for BastionsPageView {
    fn section() -> SettingsSection {
        SettingsSection::Bastions
    }

    fn should_render(&self, _ctx: &AppContext) -> bool {
        true
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<BastionsPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<BastionsPageView>) -> Self {
        SettingsPageViewHandle::Bastions(view_handle)
    }
}

struct BastionsWidget;

fn button(
    label: &str,
    mouse: &MouseStateHandle,
    action: BastionsPageAction,
    appearance: &Appearance,
) -> Box<dyn Element> {
    appearance
        .ui_builder()
        .button(ButtonVariant::Secondary, mouse.clone())
        .with_text_label(label.to_owned())
        .build()
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
        .finish()
}

fn text(content: impl Into<String>, appearance: &Appearance) -> Box<dyn Element> {
    appearance.ui_builder().span(content.into()).build().finish()
}

fn colored_text(content: impl Into<String>, color: ColorU, appearance: &Appearance) -> Box<dyn Element> {
    appearance
        .ui_builder()
        .span(content.into())
        .with_style(UiComponentStyles {
            font_color: Some(color),
            ..Default::default()
        })
        .build()
        .finish()
}

fn input(editor: &ViewHandle<EditorView>, appearance: &Appearance) -> Box<dyn Element> {
    appearance
        .ui_builder()
        .text_input(editor.clone())
        .with_style(UiComponentStyles {
            width: Some(420.),
            padding: Some(Coords {
                top: 5.,
                bottom: 5.,
                left: 8.,
                right: 8.,
            }),
            background: Some(appearance.theme().surface_2().into()),
            ..Default::default()
        })
        .build()
        .finish()
}

impl SettingsWidget for BastionsWidget {
    type View = BastionsPageView;

    fn search_terms(&self) -> &str {
        "ssh hosts bastion jump host relay otp 堡垒机 跳板机 动态口令"
    }

    fn render(&self, view: &Self::View, appearance: &Appearance, _app: &AppContext) -> Box<dyn Element> {
        let mut column = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Start);

        column.add_child(text(
            "在新建标签菜单里一键连接。密码存在 macOS 钥匙串，连接时只需输入动态口令；登录后 8 小时内再开标签无需认证。",
            appearance,
        ));

        column.add_child(
            Container::new(render_sub_header(appearance, "已配置", None))
                .with_margin_top(16.)
                .finish(),
        );
        if view.rows.is_empty() {
            column.add_child(text("还没有主机，在下面添加。", appearance));
        }
        for (index, row) in view.rows.iter().enumerate() {
            let port = row.bastion.port.map(|p| format!(":{p}")).unwrap_or_default();
            let theme = appearance.theme();
            let green = theme.terminal_colors().normal.green.into();
            let muted = blended_colors::text_sub(theme, theme.surface_1());
            let (status, status_color) = if row.connected {
                ("● 已连接", green)
            } else {
                ("○ 未连接", muted)
            };
            let (password, password_color) = if row.has_password {
                ("密码已保存", green)
            } else {
                ("密码未保存", theme.ui_warning_color())
            };
            let mut line = Flex::row()
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(10.)
                .with_child(text(
                    format!("{}  ·  {}{port}", row.bastion.name, row.bastion.account()),
                    appearance,
                ))
                .with_child(colored_text(status, status_color, appearance))
                .with_child(colored_text(password, password_color, appearance))
                .with_child(button("编辑", &row.edit_mouse, BastionsPageAction::Edit(index), appearance));
            if row.connected {
                line.add_child(button(
                    "断开",
                    &row.disconnect_mouse,
                    BastionsPageAction::Disconnect(index),
                    appearance,
                ));
            }
            line.add_child(button("删除", &row.delete_mouse, BastionsPageAction::Delete(index), appearance));
            column.add_child(Container::new(line.finish()).with_margin_bottom(6.).finish());
        }
        column.add_child(button("刷新状态", &view.refresh_mouse, BastionsPageAction::Refresh, appearance));

        let form_title = match view.editing.and_then(|index| view.rows.get(index)) {
            Some(row) => format!("编辑 {}", row.bastion.name),
            None => "添加主机".to_owned(),
        };
        column.add_child(
            Container::new(render_sub_header(appearance, form_title, None))
                .with_margin_top(20.)
                .finish(),
        );
        for editor in [
            &view.name_editor,
            &view.host_editor,
            &view.port_editor,
            &view.user_editor,
            &view.options_editor,
            &view.password_editor,
        ] {
            column.add_child(Container::new(input(editor, appearance)).with_margin_bottom(6.).finish());
        }
        if view.editing.is_some() {
            column.add_child(text("密码留空则保留原来保存的密码。", appearance));
        }
        let mut actions = Flex::row()
            .with_spacing(10.)
            .with_child(button("保存", &view.save_mouse, BastionsPageAction::Save, appearance));
        if view.editing.is_some() {
            actions.add_child(button("取消", &view.cancel_mouse, BastionsPageAction::Cancel, appearance));
        }
        column.add_child(Container::new(actions.finish()).with_margin_top(6.).finish());
        if let Some(message) = &view.message {
            column.add_child(Container::new(text(message.clone(), appearance)).with_margin_top(8.).finish());
        }
        column.finish()
    }
}
