//! The settings, shown in place of the connections.

use gpui_kit::{
    App, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, Subscription, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, StyledExt as _, h_flex,
        radio::{Radio, RadioGroup},
        v_flex,
    },
    div,
};

use crate::theme::{self, AppTheme, Appearance, ThemeChoice};

const THEMES: [(AppTheme, &str); 2] = [
    (AppTheme::Morpho, "Morpho (blue)"),
    (AppTheme::Monarch, "Monarch (orange)"),
];
const APPEARANCES: [(Appearance, &str); 3] = [
    (Appearance::System, "Same as system"),
    (Appearance::Light, "Light"),
    (Appearance::Dark, "Dark"),
];

pub struct SettingsPanel {
    focus: FocusHandle,
    _changes: Subscription,
}

impl SettingsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            // The menu and the search change them too.
            _changes: cx.observe_global::<ThemeChoice>(|_, cx| cx.notify()),
        }
    }
}

impl Focusable for SettingsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A title above a list of which one is chosen.
fn choice<T: Copy + PartialEq + 'static>(
    title: &'static str,
    options: &'static [(T, &'static str)],
    chosen: T,
    choose: fn(T, &mut App),
) -> impl IntoElement {
    let radios = options.iter().map(|(_, label)| Radio::from(*label));
    v_flex()
        .gap_3()
        .child(div().font_semibold().child(title))
        .child(
            RadioGroup::vertical(title)
                .children(radios)
                .selected_index(options.iter().position(|(value, _)| *value == chosen))
                .on_change(move |index, _, cx| {
                    if let Some((value, _)) = options.get(*index) {
                        choose(*value, cx);
                    }
                }),
        )
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("settings")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .text_sm()
            .child(
                h_flex()
                    .h_10()
                    .px_3()
                    .flex_shrink_0()
                    .font_semibold()
                    .child("Settings"),
            )
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_6()
                    .child(choice("Theme", &THEMES, theme::chosen(cx), theme::choose))
                    .child(choice(
                        "Appearance",
                        &APPEARANCES,
                        theme::appearance(cx),
                        theme::choose_appearance,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Role, TestAppContext, test::TestQueryExt as _};

    use super::*;
    use crate::testing::{Setup, Ui};

    fn pick(ui: &Ui, label: &str, cx: &mut TestAppContext) {
        let center = ui.with(cx, |window, _| {
            let radios = window.find_all_by_role(Role::RadioButton);
            let radio = radios.iter().find(|radio| radio.label() == Some(label));
            radio.unwrap().bounds().center()
        });
        ui.with(cx, |window, cx| {
            crate::testing::click_at(center, window, cx)
        });
    }

    #[gpui_kit::test]
    fn the_theme_and_the_appearance_are_chosen_in_the_settings(cx: &mut TestAppContext) {
        let ui = Setup::new().open(cx);
        cx.update(|cx| theme::init(ThemeChoice::load(None), cx));
        assert!(!ui.has("settings", cx));
        ui.click("show-settings", cx);
        assert!(ui.has("settings", cx));
        assert!(!ui.has("add-connection", cx));

        for (label, dark) in [("Dark", true), ("Light", false), ("Dark", true)] {
            pick(&ui, label, cx);
            ui.with(cx, |_, cx| assert_eq!(cx.theme().is_dark(), dark));
        }
        pick(&ui, "Monarch (orange)", cx);
        ui.with(cx, |_, cx| {
            assert_eq!(cx.theme().theme_name().as_ref(), "Timora Monarch Dark");
        });
        // The system of the tests is light.
        pick(&ui, "Same as system", cx);
        ui.with(cx, |_, cx| assert!(!cx.theme().is_dark()));

        ui.click("show-connections", cx);
        assert!(!ui.has("settings", cx));
        assert!(ui.has("add-connection", cx));
        // The button of what is shown hides it.
        ui.click("show-connections", cx);
        assert!(!ui.has("add-connection", cx));
        ui.with(cx, |window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.press("secondary-,", cx)
        });
        assert!(ui.has("settings", cx));
        // Not a switch: the shortcut never hides what it opens.
        ui.command(crate::workspace::OpenSettings, cx);
        assert!(ui.has("settings", cx));
    }
}
