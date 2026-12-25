//! The two themes of `docs/design`, and which one the user chose.
//!
//! Each has a light and a dark mode. The app follows the mode of the system.

use std::{
    fs,
    io::{self, Write as _},
    mem,
    path::{Path, PathBuf},
};

use gpui_kit::{
    App, AppContext as _, Global, Hsla, SharedString, Task, Window, actions,
    component::{ActiveTheme as _, Colorize as _, Theme, ThemeRegistry, WindowExt as _},
    rgb,
};
use serde::{Deserialize, Serialize};

use crate::commands;

actions!(theme, [UseMorpho, UseMonarch]);

const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppTheme {
    /// Blue.
    #[default]
    Morpho,
    /// Orange.
    Monarch,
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
}

/// The same values as in `docs/design/themes/app-tokens.json`.
pub fn colors(cx: &App) -> Colors {
    colors_of(chosen(cx), cx.theme().is_dark())
}

fn colors_of(theme: AppTheme, dark: bool) -> Colors {
    let watermark = match (theme, dark) {
        (AppTheme::Morpho, false) => 0xD8E0EC,
        (AppTheme::Morpho, true) => 0x2A3A5C,
        (AppTheme::Monarch, false) => 0xE2DCD9,
        (AppTheme::Monarch, true) => 0x43352E,
    };
    Colors {
        status_bar_foreground: rgb(0xFFFFFF).into(),
        watermark: rgb(watermark).into(),
    }
}

/// What `settings.json` holds.
#[derive(Serialize, Deserialize)]
struct Settings {
    version: u32,
    theme: AppTheme,
}

/// The choice and where it is kept.
#[derive(Default)]
pub struct ThemeChoice {
    theme: AppTheme,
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
            theme: settings.map(|settings| settings.theme).unwrap_or_default(),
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
}

/// Applies the chosen theme in the current mode.
fn show(cx: &mut App) {
    let theme = chosen(cx);
    let themes = ThemeRegistry::global(cx).themes();
    let find = |dark| themes.get(theme.name(dark)).cloned();
    let (Some(light), Some(dark)) = (find(false), find(true)) else {
        return;
    };
    let current = Theme::global_mut(cx);
    current.light_theme = light;
    current.dark_theme = dark;
    let mode = current.mode;
    Theme::change(mode, None, cx);
    // The observer from `init` does not see changes of the same update.
    fill_selection(cx);
}

/// Follows the light or dark mode of the system.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
}

/// The kit makes the colour of a selected row in a list almost transparent, for
/// lists where it lies above the text. Here it is below, so the colour of the
/// design can be used as it is. Every change of the theme resets it.
fn fill_selection(cx: &mut App) {
    let theme = cx.theme();
    let config = match theme.is_dark() {
        true => &theme.dark_theme,
        false => &theme.light_theme,
    };
    let color = config.colors.list_active.as_deref();
    let color = color.and_then(|color| Hsla::parse_hex(color).ok());
    // Setting it is a change too.
    if let Some(color) = color.filter(|color| *color != theme.list_active) {
        Theme::global_mut(cx).list_active = color;
    }
}

fn choose(theme: AppTheme, cx: &mut App) {
    if chosen(cx) == theme {
        return;
    }
    let choice = cx.global_mut::<ThemeChoice>();
    choice.theme = theme;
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
        let saved = cx.background_spawn(async move { save(&path, theme) }).await;
        if let Err(error) = saved {
            cx.update(|cx| report(error.to_string().into(), cx));
        }
    });
    cx.global_mut::<ThemeChoice>().saving = Some(saving);
}

fn save(path: &Path, theme: AppTheme) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    let settings = Settings {
        version: VERSION,
        theme,
    };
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
    use gpui_kit::{TestAppContext, component::ThemeMode};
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
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.theme().list_active.a, 1.);
            Theme::change(ThemeMode::Dark, None, cx);
        });
        cx.update(|cx| assert_eq!(cx.theme().list_active.a, 1.));

        assert_eq!(ThemeChoice::load(Some(path)).theme, AppTheme::Monarch);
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
                };
                assert_eq!(colors_of(theme, dark), expected);
            }
        }
    }
}
