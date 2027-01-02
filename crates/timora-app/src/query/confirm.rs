//! Asks before a query changes or deletes every row of a table.

use gpui_kit::{
    Context, ParentElement as _, SharedString, Styled as _, Window,
    component::{
        WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
        v_flex,
    },
};
use timora_core::Unconditional;

use super::tab::QueryTab;

/// The most statements to name. The rest are counted.
const SHOWN: usize = 5;

/// Runs the text if the user agrees. Otherwise nothing reaches the server, not even the
/// other statements of the text.
pub(super) fn ask(
    changes: &[Unconditional],
    (text, lines_above): (String, u32),
    window: &mut Window,
    cx: &mut Context<QueryTab>,
) {
    let lines = lines(changes, lines_above);
    let tab = cx.weak_entity();
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (tab, text) = (tab.clone(), text.clone());
        alert
            .title("Run without WHERE?")
            .description(
                v_flex()
                    .gap_2()
                    .children(lines.iter().cloned())
                    .child("Nothing has run yet."),
            )
            .footer(
                // The first in the tab order has the focus, and Enter must not change
                // the data.
                DialogFooter::new()
                    .child(
                        Button::new("run-anyway")
                            .danger()
                            .label("Run Anyway")
                            .tab_index(1)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                // Fails only when the tab was closed.
                                let _ = tab.update(cx, |tab, cx| {
                                    tab.run_confirmed(text.clone(), lines_above, window, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("cancel-run")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    });
}

/// What to say about each statement.
fn lines(changes: &[Unconditional], lines_above: u32) -> Vec<SharedString> {
    let mut lines: Vec<SharedString> = changes
        .iter()
        .take(SHOWN)
        .map(|change| {
            let (statement, verb) = match change.deletes {
                true => ("DELETE", "delete"),
                false => ("UPDATE", "change"),
            };
            let table = match change.table.as_str() {
                "" => "a table".into(),
                table => format!("“{table}”"),
            };
            let line = change.line.saturating_add(lines_above);
            format!(
                "The {statement} in line {line} has no WHERE, so it can {verb} every row of \
                 {table}."
            )
            .into()
        })
        .collect();
    let more = changes.len().saturating_sub(SHOWN);
    if more > 0 {
        lines.push(format!("{more} more statements have no WHERE either.").into());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_where_the_statements_are() {
        let change = |deletes, table: &str, line| Unconditional {
            deletes,
            table: table.into(),
            line,
        };
        assert_eq!(
            lines(&[change(true, "orders", 1), change(false, "", 3)], 2),
            [
                "The DELETE in line 3 has no WHERE, so it can delete every row of “orders”.",
                "The UPDATE in line 5 has no WHERE, so it can change every row of a table.",
            ]
        );
        let many: Vec<_> = (1..=7).map(|line| change(true, "a", line)).collect();
        let lines = lines(&many, 0);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5], "2 more statements have no WHERE either.");
    }
}
