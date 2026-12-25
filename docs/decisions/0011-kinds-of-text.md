# 11. SQL, JSON and plain text

Date: 2026-12-25. Status: accepted. MongoDB queries were added
later as a fourth kind. A query has the language of the connection of its tab.

**Decision.** A tab contains SQL, JSON or plain text. This decides its colours, and
only SQL has the controls to run and the results. For a file the extension decides.
In a tab without a file the text does, until the user chooses. The code is in
`timora-app/src/query/kind.rs`, `json.rs` and `text_file.rs`.

**Doubt changes nothing.** A query is unfinished most of the time, and the Run button
must not disappear while it is typed. So a text only becomes plain when it has three
complete words and nothing in it looks like SQL, and JSON only when it is valid. A
tab that ran a query stays SQL until it is emptied.

**CSV, XML, YAML, Markdown and logs open as plain text.** The kit has grammars for
some of them, but an editor cannot go back to those once it has a highlighter of its
own, which T-SQL needs. Colours for another kind need a `Highlighter` like the one in
`json.rs`.

**JSON is formatted without reading its values.** Going through values, as
`serde_json` does by default, would drop repeated names and change long numbers. Ours
checks the text and changes only the space between its parts. A test compares what it
accepts with `serde_json`.

**Encodings.** UTF-8, then UTF-16 with a mark, then a guess by `chardetng` with a
preference for Turkish. `encoding_rs` reads it. Both are what Firefox uses. A guess can
be wrong, so the user is told which encoding it was. Saving always writes UTF-8.

**Limits.** Files of up to 10 MB open for editing; of larger ones the start is shown. In a release build on Linux a key press in
one took at most 0.1 s, including the time of the script that measured it. The editor
measures a whole line when it wraps, and with 1 MB of JSON on one line every key took
two seconds. So texts over 1 MB, or with a line over 10,000 bytes, are not wrapped, and
such a line has no colours.

**Revisit if** larger files are needed, or the kit lets an application choose between
its own grammars and others.
