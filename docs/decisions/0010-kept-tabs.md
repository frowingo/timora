# 10. Keep open tabs in the data folder

Date: 2026-12-25. Status: accepted.

**Decision.** Timora writes the open tabs to disk while the user works and shows
them again at the next start. Quitting does not ask about text. They are in the
user's own data folder, in `~/Library/Application Support/Timora/tabs` on macOS and
`~/.local/share/timora/tabs` on Linux:

```text
tabs/
  lock                          held for a moment while folders change hands
  <window>/
    lock                        held as long as that Timora runs
    window.json                 the version, the order, and what is known of each tab
    <tab>-<number>.txt          the text of a tab, UTF-8
```

The code is in `timora-app/src/query/kept.rs`.

**Why.** Someone who quits wants to go on later, not to decide about each tab. Text
that was never saved to a file is part of that, and a crash should not lose it either.

**How it stays whole**

- Changes are written at most once a second, away from the UI thread, and a last
  time before the window closes. Only texts that changed are written.
- A changed text gets a new file name. `window.json` is replaced in one step after
  that, and only then do old texts go. A crash in between leaves a list whose texts
  all exist.
- A running Timora holds a lock on its folder. A second one gets a folder of its own.
  The next start takes over all folders that nobody holds, so their tabs come
  together in one window.
- A damaged list is renamed, every text that is found is opened, and the user is
  told. A list from a newer version is left alone.
- If writing fails, the window says so, and only then does quitting ask.

**Secrets.** Scripts can contain passwords. On macOS and Linux only the user can
read the folders and files. Nothing of a text goes to `connections.json`, to an
error message or to a log. The password of a connection is not in there, only what
`connections.json` has as well. This is not encrypted: whoever can read the files of
the user can read these.

**Considered.** One file with everything is simpler, but every key press in a small
tab would write a long script in another tab again. SQLite does the same as the
rules above, but adds a large C library.

**Changing the format.** Raise `VERSION` only if an older Timora would misread the
list or lose something by writing it. The test `reads_the_first_format` keeps the
first format readable. 3 added files that are only shown: an older Timora would show
them as empty texts, and saving one would destroy the file.
