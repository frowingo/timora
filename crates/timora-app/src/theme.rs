//! The two themes of `docs/design`, and which one the user chose.
//!
//! Each has a light and a dark mode. The app follows the system unless the user
//! chose one of them.

use std::{
    fs,
    io::{self, Write as _},
    mem,
    path::{Path, PathBuf},
};

use gpui_kit::{
    App, AppContext as _, Global, Hsla, SharedString, Task, Window, actions,
    component::{ActiveTheme as _, Colorize as _, Theme, ThemeMode, ThemeRegistry, WindowExt as _},
    rgb,
};
use serde::{Deserialize, Serialize};

use crate::commands;

actions!(
    theme,
    [
        UseMorpho,
        UseMonarch,
        UseSystemAppearance,
        UseLightAppearance,
        UseDarkAppearance
    ]
);

const VERSION: u32 = 1;
/// The name that GPUI has for it.
pub const SYSTEM_FONT: &str = ".SystemUIFont";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppTheme {
    /// Blue.
    #[default]
    Morpho,
    /// Orange.
    Monarch,
}

/// Light or dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Whatever the system has, also when it changes.
    #[default]
    System,
    Light,
    Dark,
}

impl AppTheme {
    fn name(self, dark: bool) -> &'static str {
        match (self, dark) {
            (Self::Morpho, false) => "Timora Morpho Light",
            (Self::Morpho, true) => "Timora Morpho Dark",
            (Self::Monarch, false) => "Timora Monarch Light",
            (Self::Monarch, true) => "Timora Monarch Dark",
        }
    }
}

/// Colours for which the kit has no name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub status_bar_foreground: Hsla,
    pub watermark: Hsla,
    pub activity_bar: Hsla,
    pub activity_bar_foreground: Hsla,
    pub activity_bar_active: Hsla,
    pub activity_bar_active_foreground: Hsla,
}

/// The same values as in `docs/design/themes/app-tokens.json`.
pub fn colors(cx: &App) -> Colors {
    colors_of(chosen(cx), cx.theme().is_dark())
}

fn colors_of(theme: AppTheme, dark: bool) -> Colors {
    let (watermark, bar, foreground, active) = match (theme, dark) {
        (AppTheme::Morpho, false) => (0xD8E0EC, 0x0F2148, 0xA9BBDF, 0x2A4585),
        (AppTheme::Morpho, true) => (0x2A3A5C, 0x070C18, 0x8193B5, 0x1E3565),
        (AppTheme::Monarch, false) => (0xE2DCD9, 0x241A17, 0xC4B3AA, 0x5A3421),
        (AppTheme::Monarch, true) => (0x43352E, 0x0D0908, 0xA08F86, 0x4D2B18),
    };
    Colors {
        status_bar_foreground: rgb(0xFFFFFF).into(),
        watermark: rgb(watermark).into(),
        activity_bar: rgb(bar).into(),
        activity_bar_foreground: rgb(foreground).into(),
        activity_bar_active: rgb(active).into(),
        activity_bar_active_foreground: rgb(0xFFFFFF).into(),
    }
}

/// What `settings.json` holds.
#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    version: u32,
    theme: AppTheme,
    /// Older files do not have it.
    #[serde(default)]
    appearance: Appearance,
    /// The font of the interface, or that of the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font: Option<SharedString>,
}

/// The choice and where it is kept.
#[derive(Default)]
pub struct ThemeChoice {
    theme: AppTheme,
    appearance: Appearance,
    font: Option<SharedString>,
    /// `None` keeps it only until the app ends.
    path: Option<PathBuf>,
    /// Writes the last choice.
    saving: Option<Task<()>>,
}

impl Global for ThemeChoice {}

impl ThemeChoice {
    pub fn standard_path() -> Option<PathBuf> {
        let folder = match cfg!(target_os = "linux") {
            true => "timora",
            false => "Timora",
        };
        dirs::config_dir().map(|config| config.join(folder).join("settings.json"))
    }

    /// Reads the file. Without one that can be read it is the main theme: a
    /// colour is no reason to bother anyone at the start.
    pub fn load(path: Option<PathBuf>) -> Self {
        let text = path.as_ref().and_then(|path| fs::read(path).ok());
        let settings = text.and_then(|text| serde_json::from_slice::<Settings>(&text).ok());
        Self {
            theme: settings.as_ref().map(|all| all.theme).unwrap_or_default(),
            appearance: settings
                .as_ref()
                .map(|all| all.appearance)
                .unwrap_or_default(),
            font: settings.and_then(|all| all.font),
            path,
            saving: None,
        }
    }
}

pub fn chosen(cx: &App) -> AppTheme {
    cx.try_global::<ThemeChoice>()
        .map(|choice| choice.theme)
        .unwrap_or_default()
}

pub fn appearance(cx: &App) -> Appearance {
    cx.try_global::<ThemeChoice>()
        .map(|choice| choice.appearance)
        .unwrap_or_default()
}

/// `None` is the font of the system.
pub fn font(cx: &App) -> Option<SharedString> {
    cx.try_global::<ThemeChoice>()?.font.clone()
}

/// Makes the themes known to the kit and shows the chosen one.
pub fn init(choice: ThemeChoice, cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    for themes in [
        include_str!("../../../docs/design/themes/morpho.json"),
        include_str!("../../../docs/design/themes/monarch.json"),
    ] {
        // They are part of the app, and a test reads them. Without them the
        // kit's own theme stays.
        let _ = registry.load_themes_from_str(themes);
    }
    cx.set_global(choice);
    cx.observe_global::<Theme>(fill_selection).detach();
    show(cx);
    cx.on_action(|_: &UseMorpho, cx| choose(AppTheme::Morpho, cx));
    cx.on_action(|_: &UseMonarch, cx| choose(AppTheme::Monarch, cx));
    cx.on_action(|_: &UseSystemAppearance, cx| choose_appearance(Appearance::System, cx));
    cx.on_action(|_: &UseLightAppearance, cx| choose_appearance(Appearance::Light, cx));
    cx.on_action(|_: &UseDarkAppearance, cx| choose_appearance(Appearance::Dark, cx));
}

/// Applies the choice. The window adds the mode of the system.
fn show(cx: &mut App) {
    let (theme, appearance) = (chosen(cx), appearance(cx));
    let themes = ThemeRegistry::global(cx).themes();
    let find = |dark| themes.get(theme.name(dark)).cloned();
    let (Some(light), Some(dark)) = (find(false), find(true)) else {
        return;
    };
    let current = Theme::global_mut(cx);
    current.light_theme = light;
    current.dark_theme = dark;
    let mode = match appearance {
        Appearance::System => current.mode,
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    Theme::change(mode, None, cx);
    // A font that is not installed any more stays chosen, in case it comes back.
    let installed = |font: &SharedString| {
        let fonts = cx.text_system().all_font_names();
        fonts.iter().any(|name| name == font.as_ref())
    };
    let font = font(cx).filter(installed);
    Theme::update(cx, |theme| {
        theme.font_family = font.unwrap_or(SYSTEM_FONT.into());
    });
    // The observer from `init` does not see changes of the same update.
    fill_selection(cx);
}

/// Takes the mode of the system, unless the user chose one.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    if appearance(cx) == Appearance::System {
        Theme::sync_system_appearance(Some(window), cx);
    }
}

/// The kit makes the colour of a selected row in a list almost transparent, for
/// lists where it lies above the text. Here it is below, so the colour of the
/// design can be used as it is. Every change of the theme resets it.
///
/// In a table the same colour also lies above the text of a selected cell. There a
/// transparent one that is strong enough looks like the one of the design.
fn fill_selection(cx: &mut App) {
    let theme = cx.theme();
    let config = match theme.is_dark() {
        true => &theme.dark_theme,
        false => &theme.light_theme,
    };
    let color = config.colors.list_active.as_deref();
    let color = color.and_then(|color| Hsla::parse_hex(color).ok());
    let list = color.unwrap_or(theme.list_active);
    let strength = if theme.is_dark() { 0.25 } else { 0.18 };
    let table = theme.table_active_border.alpha(strength);
    // Setting it is a change too.
    if (list, table) != (theme.list_active, theme.table_active) {
        let theme = Theme::global_mut(cx);
        theme.list_active = list;
        theme.table_active = table;
        theme.tokens.table_active = table.into();
    }
}

pub fn choose(theme: AppTheme, cx: &mut App) {
    if chosen(cx) != theme {
        cx.global_mut::<ThemeChoice>().theme = theme;
        apply(cx);
    }
}

pub fn choose_appearance(value: Appearance, cx: &mut App) {
    if appearance(cx) != value {
        cx.global_mut::<ThemeChoice>().appearance = value;
        apply(cx);
    }
}

pub fn choose_font(value: Option<SharedString>, cx: &mut App) {
    if font(cx) != value {
        cx.global_mut::<ThemeChoice>().font = value;
        apply(cx);
    }
}

/// Shows a new choice and keeps it.
fn apply(cx: &mut App) {
    let choice = cx.global_mut::<ThemeChoice>();
    let settings = Settings {
        version: VERSION,
        theme: choice.theme,
        appearance: choice.appearance,
        font: choice.font.clone(),
    };
    let path = choice.path.clone();
    let before = mem::take(&mut choice.saving);
    show(cx);
    // The menu has a mark at the chosen one.
    commands::set_menus(cx);

    let Some(path) = path else {
        return;
    };
    let saving = cx.spawn(async move |cx| {
        // So that the last choice is the one that stays.
        if let Some(before) = before {
            before.await;
        }
        let saved = cx
            .background_spawn(async move { save(&path, settings) })
            .await;
        if let Err(error) = saved {
            cx.update(|cx| report(error.to_string().into(), cx));
        }
    });
    cx.global_mut::<ThemeChoice>().saving = Some(saving);
}

fn save(path: &Path, settings: Settings) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut file, &settings)?;
    file.write_all(b"\n")?;
    file.persist(path)?;
    Ok(())
}

fn report(error: SharedString, cx: &mut App) {
    let Some(window) = cx.active_window() else {
        return;
    };
    // Fails only when the window is closing.
    let _ = window.update(cx, |_, window, cx| {
        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .title("Couldn’t keep the theme")
                .description(format!("The next start will use the last one. {error}."))
        });
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use serde_json::Value;

    use super::*;

    const ALL: [AppTheme; 2] = [AppTheme::Morpho, AppTheme::Monarch];

    #[gpui_kit::test]
    fn every_theme_is_there_and_can_be_chosen(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new").join("settings.json");
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(ThemeChoice::load(Some(path.clone())), cx);
            assert_eq!(chosen(cx), AppTheme::Morpho);
            for theme in ALL {
                for dark in [false, true] {
                    let themes = ThemeRegistry::global(cx).themes();
                    assert_eq!(themes[theme.name(dark)].mode.is_dark(), dark);
                }
            }
            let blue = cx.theme().primary;
            cx.dispatch_action(&UseMonarch);
            assert_ne!(cx.theme().primary, blue);
            assert!(cx.theme().theme_name().starts_with("Timora Monarch"));
            cx.dispatch_action(&UseMorpho);
            cx.dispatch_action(&UseMonarch);
            cx.dispatch_action(&UseDarkAppearance);
            assert!(cx.theme().is_dark());
            cx.dispatch_action(&UseLightAppearance);
            assert!(!cx.theme().is_dark());
            // One that this computer does not have stays chosen.
            choose_font(Some("No Such Font".into()), cx);
            assert_eq!(cx.theme().font_family, SYSTEM_FONT);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.theme().list_active.a, 1.);
            assert_eq!(cx.theme().table_active.a, 0.18);
            Theme::change(ThemeMode::Dark, None, cx);
        });
        cx.update(|cx| {
            assert_eq!(cx.theme().list_active.a, 1.);
            assert_eq!(cx.theme().table_active.a, 0.25);
        });

        let choice = ThemeChoice::load(Some(path.clone()));
        assert_eq!(choice.theme, AppTheme::Monarch);
        assert_eq!(choice.appearance, Appearance::Light);
        assert_eq!(choice.font.as_deref(), Some("No Such Font"));

        // Before the appearance could be chosen.
        fs::write(&path, r#"{ "version": 1, "theme": "monarch" }"#).unwrap();
        let choice = ThemeChoice::load(Some(path));
        assert_eq!(choice.theme, AppTheme::Monarch);
        assert_eq!(choice.appearance, Appearance::System);
    }

    #[test]
    fn a_file_that_makes_no_sense_means_the_main_theme() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        for text in ["", "{", r#"{ "version": 1, "theme": "other" }"#] {
            fs::write(&path, text).unwrap();
            assert_eq!(
                ThemeChoice::load(Some(path.clone())).theme,
                AppTheme::Morpho
            );
        }
    }

    #[test]
    fn colours_are_those_of_the_design() {
        let tokens = include_str!("../../../docs/design/themes/app-tokens.json");
        let tokens: Value = serde_json::from_str(tokens).unwrap();
        for (theme, name) in ALL.into_iter().zip(["morpho", "monarch"]) {
            for (dark, mode) in [(false, "light"), (true, "dark")] {
                let color = |token: &str| {
                    let hex = tokens[name][mode][token].as_str().unwrap();
                    Hsla::from(rgb(u32::from_str_radix(&hex[1..], 16).unwrap()))
                };
                let expected = Colors {
                    status_bar_foreground: color("status_bar.foreground"),
                    watermark: color("watermark.foreground"),
                    activity_bar: color("activity_bar.background"),
                    activity_bar_foreground: color("activity_bar.foreground"),
                    activity_bar_active: color("activity_bar.active.background"),
                    activity_bar_active_foreground: color("activity_bar.active.foreground"),
                };
                assert_eq!(colors_of(theme, dark), expected);
            }
        }
    }
}
