# Design

How Timora should look: an icon, two themes and the frame of the main window.
The themes, the window and the start screen are in the app. The icon, search and the
activity bar are not. The steps are in [`docs/roadmap.md`](../roadmap.md),
under "Interface design".

The editable drawings are on a
[canvas](https://claude.ai/artifact/Tf762z8QSGvj3eKQFo2iKY) that only the owner can
open. `screens/` has a picture of each one, 1280 by 800, at the state of 2026-12-25.
The data in them is invented.

## Icon

A butterfly. Its body is a database cylinder, and the brackets on its wings put the
body in a code tag.

**Decided by the owner on 2026-12-25:** the app icon is the butterfly with brackets on
its wings, and it follows the theme chosen in the app.

- Morpho: `icons/app-icon-morpho.svg`, a white body and blue wings on dark blue. This is
  the main icon.
- Monarch: `icons/app-icon-monarch.svg`, a white body and orange wings on dark brown.

Light or dark mode does not change the icon.

**On macOS** the bundle has one fixed icon, the main one. Finder shows it, and so does
the Dock while Timora is closed. The running app replaces its icon in the Dock, at the
start and when the theme changes. GPUI 0.3.0 has no function for that. AppKit has
`NSApplication.setApplicationIconImage`, which is `unsafe` in `objc2-app-kit`, and this
workspace forbids `unsafe` code. Settle that first, for example with a safe wrapper from
another crate, and write it down in `docs/decisions/`.

| File in `icons/` | Use |
| --- | --- |
| `app-icon-morpho.svg` | **The main app icon**, for the bundle and the Morpho theme. 1024 by 1024 with the margin macOS expects |
| `app-icon-monarch.svg` | The app icon while the Monarch theme is chosen, same size |
| `timora-{theme}-{mode}.svg` | The mark in colour, on a background of that mode |
| `timora-small.svg` | 20 pixels and smaller: no antennae or brackets, two disks |
| `timora-mono.svg` | One colour, for the watermark. Icons in the app get their colour from the interface |

The brackets are holes in all but the app icons, so the mark works on any background.
`screens/icon-options.png` shows two directions that were not chosen.

The name is written `timora` in Bricolage Grotesque Bold, outside the app only. The
interface keeps the font of the system.

## Themes

`themes/morpho.json` (blue, the default) and `themes/monarch.json` (orange) each have
a light and a dark mode. They are theme sets of GPUI Kit 1.1.0:
`ThemeRegistry::load_themes_from_str` reads them, tested on 2026-12-25. The app keeps
following the light or dark mode of the system, and the user chooses the theme.

`themes/app-tokens.json` has colours for which the kit has no name: the activity bar,
the watermark and the text of the status bar. They belong in one module of the app, not
at the places that use them.

Text has a contrast of at least 4.5:1 on the backgrounds it is drawn on. Keep that when
changing a colour. Line numbers are the exception, with at least 3.6:1.

## Main window

Sizes are in pixels at the default font size. Use the kit's helpers in code.

| Part | Size | Notes |
| --- | --- | --- |
| Title bar | 34 high, the kit's own | Search in the middle, up to 460 wide. On the right, buttons to hide the sidebar and the results |
| Activity bar | 52 wide | Buttons of 38 with icons of 20. The selected one is filled, without a line at its edge, as the design guides ask |
| Sidebar | 280 wide, resizable as today | Header of 40, rows of 28 with rounded ends |
| Query tabs | 38 high | A dot in the main colour for unsaved text |
| Query toolbar | 42 high | Only the icon of Run has the main colour |
| Output | Header of 38 | Results, Messages and Export |
| Status bar | 26 high | Filled with the colour of the theme |

What was new compared with the app before:

- **Connection state.** A connected server has a dark icon with a green dot, any other a
  grey icon without one. Not connected is normal, so it is not red. Red is for a
  connection that failed.
- **Status bar.** It shows the connection and database of the active tab on the left,
  and how its last run went on the right. That replaces the line under the results. The
  message about the row limit stays with the results. The kit's `StatusBar` draws its
  text in `muted_foreground`, which is not readable here, so set the text colour.
- **Start screen.** Shown when no tab is open, also after closing the last one. `⇧⌘N`
  for Add Connection is new.

The app differs from the pictures in these points:

- Row counts are the server's estimates, so they keep their `~`: `~1,204,331`.
- Each kind of database has its own icon, as the owner asked before, not the cylinder.
- The strip of the kit that selects a row is left of the row numbers.
- `Table | JSON` stands next to Export for documents.

Not built yet, so leave each out until it works: search (`⌘P`), Files, History and
Settings. An activity bar with one button has no use, so it comes with the second.
