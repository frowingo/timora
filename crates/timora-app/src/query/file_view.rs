//! Shows files that cannot be edited here: pictures, the start of a very large
//! text, and for anything else what it is.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Render, RenderImage, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task,
    TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Sizable as _,
        button::Button,
        empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle},
        h_flex,
        input::{Editor, EditorState},
        spinner::Spinner,
        v_flex,
    },
    div, img, relative, rems,
};
use image::{DynamicImage, Frame, ImageDecoder as _, ImageReader};

use super::{folding, highlight, kind::Kind, text_file};
use crate::files::reveal_label;

/// Not every graphics card takes more, and no screen shows more.
const LARGEST_SIDE: u32 = 4096;

pub struct FileView {
    path: PathBuf,
    focus: FocusHandle,
    shown: Shown,
    search: Option<Subscription>,
    _loading: Task<()>,
}

enum Shown {
    /// Until the file has been read.
    Nothing,
    Picture {
        image: Arc<RenderImage>,
        about: SharedString,
    },
    Text {
        editor: Entity<EditorState>,
        about: SharedString,
    },
    Other {
        title: &'static str,
        about: SharedString,
    },
}

enum Loaded {
    Picture { image: RenderImage, about: String },
    Text { text: String, about: String },
    Other(String),
}

impl FileView {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            // The window keeps what it has drawn until it is told otherwise.
            if let Shown::Picture { image, .. } = &this.shown {
                cx.drop_image(Arc::clone(image), None);
            }
        })
        .detach();
        let load = cx.background_spawn({
            let path = path.clone();
            async move { load(&path) }
        });
        Self {
            path,
            focus: cx.focus_handle(),
            shown: Shown::Nothing,
            search: None,
            _loading: cx.spawn_in(window, async move |this, cx| {
                let loaded = load.await;
                // Fails only when the tab was closed.
                let _ = this.update_in(cx, |this, window, cx| this.show(loaded, window, cx));
            }),
        }
    }

    fn show(
        &mut self,
        loaded: Result<Loaded, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let had_focus = self.focus.is_focused(window);
        // The start of a query has no colours, only JSON does.
        let kind = Kind::of_file(&self.path).unwrap_or(Kind::Text);
        self.shown = match loaded {
            Ok(Loaded::Picture { image, about }) => Shown::Picture {
                image: Arc::new(image),
                about: about.into(),
            },
            Ok(Loaded::Text { text, about }) => Shown::Text {
                editor: cx.new(|cx| {
                    // Wrapping a text of this size blocks the window for seconds.
                    let mut editor = EditorState::new(window, cx)
                        .line_number(true)
                        .folding(kind == Kind::Json)
                        .soft_wrap(false);
                    editor.set_highlighter_factory(highlight::factory(kind, None), cx);
                    folding::show_dots(&mut editor, cx);
                    editor.set_value(text, window, cx);
                    editor
                }),
                about: about.into(),
            },
            Ok(Loaded::Other(about)) => Shown::Other {
                title: "Timora can’t show this file",
                about: about.into(),
            },
            Err(error) => Shown::Other {
                title: "Couldn’t open the file",
                about: error.into(),
            },
        };
        if let Shown::Text { editor, .. } = &self.shown {
            self.search = Some(folding::open_matches(editor, cx));
        }
        if had_focus {
            self.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }
}

impl Focusable for FileView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.shown {
            Shown::Text { editor, .. } => editor.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

/// Waits for the disk.
fn load(path: &Path) -> Result<Loaded, String> {
    let (start, size) = text_file::start(path)?;
    let bytes = size_label(size);
    if image::guess_format(&start).is_ok()
        && let Ok((image, (width, height))) = picture(path)
    {
        return Ok(Loaded::Picture {
            image,
            about: format!("{width} × {height} pixels, {bytes}"),
        });
    }
    let whole = start.len() as u64 == size;
    Ok(match text_file::text_of_start(start) {
        Some(text) => Loaded::Text {
            about: match whole {
                true => format!("{bytes}, read-only"),
                false => format!(
                    "The first {} of {bytes}. A file of this size can’t be edited here.",
                    size_label(text_file::MAX_SIZE)
                ),
            },
            text,
        },
        None => Loaded::Other(format!(
            "It is neither text nor a picture. Its size is {bytes}."
        )),
    })
}

/// The picture and its size in the file.
fn picture(path: &Path) -> image::ImageResult<(RenderImage, (u32, u32))> {
    // It refuses what would need too much memory.
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let size = (image.width(), image.height());
    if size.0.max(size.1) > LARGEST_SIDE {
        image = image.thumbnail(LARGEST_SIDE, LARGEST_SIDE);
    }
    let mut pixels = image.into_rgba8();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        // The order in which the window wants the colours.
        pixel.swap(0, 2);
    }
    Ok((RenderImage::new(vec![Frame::new(pixels)]), size))
}

fn size_label(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut size = bytes as f64 / 1024.;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    match size < 10. && size.fract() >= 0.05 {
        true => format!("{size:.1} {}", UNITS[unit]),
        false => format!("{size:.0} {}", UNITS[unit]),
    }
}

impl Render for FileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = match &self.shown {
            Shown::Picture { about, .. } | Shown::Text { about, .. } => about.clone(),
            Shown::Nothing | Shown::Other { .. } => SharedString::default(),
        };
        let toolbar = h_flex()
            .h(rems(2.625))
            .px_3()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().min_w_0().truncate().child(about.clone()))
            .child(
                Button::new("reveal-file")
                    .outline()
                    .small()
                    .label(reveal_label())
                    .on_click(cx.listener(|this, _, _, cx| cx.reveal_path(&this.path))),
            );
        let middle = || h_flex().size_full().justify_center();
        let (content, label) = match &self.shown {
            Shown::Nothing => (
                middle().child(Spinner::new()).into_any_element(),
                "Loading".into(),
            ),
            Shown::Picture { image, .. } => (
                div()
                    .size_full()
                    .p_4()
                    .child(
                        img(Arc::clone(image))
                            .size_full()
                            .object_fit(ObjectFit::ScaleDown),
                    )
                    .into_any_element(),
                SharedString::from(format!("Picture, {about}")),
            ),
            Shown::Text { editor, .. } => (
                Editor::new(editor)
                    .readonly(true)
                    .aria_label("Text of the file")
                    .bordered(false)
                    .p_0()
                    .h(relative(1.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .into_any_element(),
                about,
            ),
            Shown::Other { title, about } => (
                middle()
                    .child(
                        Empty::new().header(
                            EmptyHeader::new()
                                .title(EmptyTitle::new().child(*title))
                                .description(EmptyDescription::new().child(about.clone())),
                        ),
                    )
                    .into_any_element(),
                SharedString::from(format!("{title}. {about}")),
            ),
        };
        v_flex()
            .id("file-view")
            .role(gpui_kit::Role::Group)
            .aria_label(label)
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(content))
    }
}

/// So that a missing file is not taken for an empty one.
pub fn stamp(path: &Path) -> Result<text_file::Stamp, io::Error> {
    fs::metadata(path).map(|about| text_file::Stamp::of(&about))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_pictures_are_made_smaller() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("wide.jpg");
        image::RgbImage::new(9000, 30).save(&path).unwrap();
        let (image, size) = picture(&path).unwrap();
        assert_eq!(size, (9000, 30));
        assert_eq!(image.size(0).width.0, 4096);

        // The extension says nothing, and what is damaged is no picture.
        let damaged = folder.path().join("a.png");
        fs::write(&damaged, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        assert!(matches!(load(&damaged), Ok(Loaded::Other(_))));
        assert!(load(&folder.path().join("missing")).is_err());
    }

    #[test]
    fn sizes_are_easy_to_read() {
        let labels = [0, 1023, 1024, 1536, 10 * 1024 * 1024, 5 << 30].map(size_label);
        let expected = ["0 bytes", "1023 bytes", "1 KB", "1.5 KB", "10 MB", "5 GB"];
        assert_eq!(labels, expected);
    }
}
