# 9. Colour T-SQL by its words

Date: 2026-12-25. Status: accepted.

**Decision.** The query editor colours words, text, numbers and comments, one line
at a time, and does not parse statements. A driver offers a `Highlighter`
(`timora-core/src/highlight.rs`), and the one for T-SQL is in
`sql_server/highlight.rs`. It finds text, quoted names and comments with the same
scanner that splits a script at `GO`. The kit's SQL grammar is no longer built in.

**Why.** The kit's grammar is for SQL in general. It does not know `TOP`, and after
a word it does not know, the rest of the statement loses its colours. While
typing, a statement is unfinished most of the time, so any grammar has to recover
from errors all the time. Looking at words has nothing to recover from. It is also
fast: in a script of 50,000 lines (3 MB) a key press takes under 1 ms in a release
build, and opening a comment at the very top 25 ms.

**Grammars for T-SQL.** Three exist as crates, all under the MIT licence. We
compared their sources and history, and did not build or run them.

| Crate | Against it |
| --- | --- |
| `tree-sitter-mssql` 1.1.1 | Active, but three months old, with 29 MB of generated C to compile |
| `tree-sitter-tsql` 0.1.0 | One release, no rules for colours |
| `tree-sitter-sequel-tsql` 0.4.2 | Not updated since February 2026, 40 MB of generated C |

**Cost.** Lists of keywords, types and functions that we keep ourselves. A name
that is also a keyword, such as a column called `date`, is coloured unless a dot
comes before it or it is in brackets. Parts of a script can no longer be folded,
because folding needs to know where a statement ends. JSON can, because its brackets
are enough (`query/folding.rs`).

**Other databases.** PostgreSQL can bring its own `Highlighter`, or go back to the
kit's grammar with the `tree-sitter-sql` feature. MongoDB can use either as well.
The choice is made in `query/highlight.rs`. A tab gets its colours for SQL when it
opens, which has to change once connections can be of different kinds. An editor that
had a highlighter of ours cannot go back to the kit's grammars, see
[decision 11](0011-kinds-of-text.md).

**Revisit if** we need more than colours from the text, such as folding
SQL or completion. Then try `tree-sitter-mssql` first.
