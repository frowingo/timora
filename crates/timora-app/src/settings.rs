//! The settings, shown in place of the connections.

use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, StyledExt as _, h_flex,
        radio::{Radio, RadioGroup},
        searchable_list::{SearchableListItem, SearchableVec},
        select::{Select, SelectEvent, SelectState},
        v_flex,
    },
    div,
};

use crate::theme::{self, AppTheme, Appearance, ThemeChoice};

const SYSTEM_FONT: &str = "Same as system";
const THEMES: [(AppTheme, &str); 2] = [
    (AppTheme::Morpho, "Morpho (blue)"),
    (AppTheme::Monarch, "Monarch (orange)"),
];
const APPEARANCES: [(Appearance, &str); 3] = [
    (Appearance::System, "Same as system"),
    (Appearance::Light, "Light"),
    (Appearance::Dark, "Dark"),
];

/// A font in the list, written in itself so that the user sees what it looks like.
#[derive(Clone)]
struct Font(SharedString);

impl Font {
    fn family(&self) -> SharedString {
        match self.0 == SYSTEM_FONT {
            true => theme::SYSTEM_FONT.into(),
            false => self.0.clone(),
        }
    }
}

impl SearchableListItem for Font {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.0.clone()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div().font_family(self.family()).child(self.0.clone())
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

pub struct SettingsPanel {
    focus: FocusHandle,
    fonts: Entity<SelectState<SearchableVec<Font>>>,
    /// Asks the system for its fonts.
    listing: Option<Task<()>>,
    _changes: [Subscription; 2],
}

impl SettingsPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let fonts = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let chosen = cx.subscribe(&fonts, |_, _, event: &SelectEvent<_>, cx| {
            if let SelectEvent::Confirm(Some(font)) = event {
                let font: &SharedString = font;
                theme::choose_font((font != SYSTEM_FONT).then(|| font.clone()), cx);
            }
        });
        Self {
            fonts,
            listing: None,
            focus: cx.focus_handle(),
            // The menu and the search change them too.
            _changes: [
                chosen,
                cx.observe_global::<ThemeChoice>(|_, cx| cx.notify()),
            ],
        }
    }

    /// Reads which fonts the system has, each time the settings are opened.
    pub fn list_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let system = cx.text_system().clone();
        let names = cx.background_spawn(async move { system.all_font_names() });
        self.listing = Some(cx.spawn_in(window, async move |this, cx| {
            // Those with a dot are for the system itself.
            let names = names
                .await
                .into_iter()
                .filter(|name| !name.starts_with('.'));
            let names = std::iter::once(SYSTEM_FONT.into()).chain(names.map(SharedString::from));
            let names = SearchableVec::new(names.map(Font).collect::<Vec<_>>());
            // Fails only when the window is closing.
            let _ = this.update_in(cx, |this, window, cx| {
                let chosen = theme::font(cx).unwrap_or(SYSTEM_FONT.into());
                this.fonts.update(cx, |fonts, cx| {
                    fonts.set_items(names, window, cx);
                    fonts.set_selected_value(&chosen, window, cx);
                });
            });
        }));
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
                    ))
                    .child(
                        v_flex()
                            .gap_3()
                            .child(div().font_semibold().child("Interface font"))
                            .child(
                                Select::new(&self.fonts)
                                    .id("choose-font")
                                    .accessibility_label("Interface font")
                                    .placeholder(
                                        // One that is not installed any more.
                                        theme::font(cx).unwrap_or(SYSTEM_FONT.into()),
                                    )
                                    .search_placeholder("Search fonts"),
                            ),
                    ),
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
