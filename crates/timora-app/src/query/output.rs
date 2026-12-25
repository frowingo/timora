//! What a run produced: its results, its messages and how it ended.

use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ListAlignment, ListState, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Sizable as _, h_flex,
        spinner::Spinner,
        tab::{Tab, TabBar},
        table::{DataTable, TableState},
        v_flex,
    },
    div, list,
    prelude::FluentBuilder as _,
    px,
};
use timora_core::{
    DriverError, ErrorKind, MESSAGE_LIMIT, MessageKind, QueryEvent, RESULT_LIMIT, RowCount,
};

use super::result::ResultTable;

/// More results than this get a menu, because their tabs do not fit.
const TABS_WITHOUT_MENU: usize = 6;

pub struct Output {
    results: Vec<Entity<TableState<ResultTable>>>,
    messages: Vec<Message>,
    /// Draws only the visible messages.
    message_list: ListState,
    shown: Shown,
    /// The user picked `shown` during this run, so it stays.
    picked: bool,
    status: Status,
    /// Rows of all results.
    rows: usize,
    row_limit: Option<usize>,
    /// Updates the time while a query runs.
    clock: Task<()>,
}

struct Message {
    kind: MessageKind,
    /// The number and the line of an error.
    source: Option<SharedString>,
    text: SharedString,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Result(usize),
    Messages,
}

enum Status {
    Idle,
    Running { phase: Phase, since: Instant },
    Ended { how: &'static str, after: Duration },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Running,
    Cancelling,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::Running => "Running",
            Self::Cancelling => "Cancelling",
        }
    }
}

impl Output {
    pub fn new() -> Self {
        Self {
            results: Vec::new(),
            messages: Vec::new(),
            message_list: ListState::new(0, ListAlignment::Top, px(200.)),
            shown: Shown::Result(0),
            picked: false,
            status: Status::Idle,
            rows: 0,
            row_limit: None,
            clock: Task::ready(()),
        }
    }

    /// Clears the last run and starts the clock.
    pub fn start(&mut self, phase: Phase, cx: &mut Context<Self>) {
        *self = Self::new();
        self.status = Status::Running {
            phase,
            since: Instant::now(),
        };
        self.clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        cx.notify();
    }

    pub fn set_phase(&mut self, next: Phase, cx: &mut Context<Self>) {
        if let Status::Running { phase, since } = &mut self.status {
            // Connecting is not part of how long the query took.
            if *phase == Phase::Connecting {
                *since = Instant::now();
            }
            *phase = next;
        }
        cx.notify();
    }

    pub fn receive(&mut self, event: QueryEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            QueryEvent::TableStarted(columns) => {
                self.add_result(ResultTable::new(columns), window, cx);
            }
            QueryEvent::DocumentsStarted => {
                self.add_result(ResultTable::documents(), window, cx);
            }
            QueryEvent::Rows(rows) => {
                self.rows += rows.len();
                self.fill(cx, |result| result.add(rows));
            }
            QueryEvent::Documents(documents) => {
                self.rows += documents.len();
                self.fill(cx, |result| result.add_documents(documents));
            }
            QueryEvent::Message(message) => self.add_message(Message {
                kind: message.kind,
                source: (message.kind == MessageKind::Error).then(|| "Error".into()),
                text: message.text.into(),
            }),
            QueryEvent::MessageLimitReached => self.note(format!(
                "Only the first {} messages are shown.",
                count(MESSAGE_LIMIT)
            )),
            QueryEvent::ResultLimitReached => self.note(format!(
                "Only the first {} results are shown.",
                count(RESULT_LIMIT)
            )),
            QueryEvent::RowLimitReached(limit) => {
                self.row_limit = Some(limit);
                self.note(format!(
                    "{} Any results after them are left out.",
                    limit_text(limit)
                ));
            }
        }
        cx.notify();
    }

    /// Ends the run. What arrived before an error stays.
    pub fn finish(&mut self, result: Result<(), DriverError>, cx: &mut Context<Self>) {
        let Status::Running { phase, since } = self.status else {
            return;
        };
        let how = match &result {
            Ok(()) => "Completed",
            Err(error) if error.kind == ErrorKind::Cancelled => "Cancelled",
            Err(_) => "Failed",
        };
        let after = match phase {
            Phase::Connecting => Duration::ZERO,
            _ => since.elapsed(),
        };
        self.status = Status::Ended { how, after };
        self.clock = Task::ready(());

        match result {
            Ok(()) if self.results.is_empty() => {
                self.note("The query completed without results.".into());
                self.suggest(Shown::Messages);
            }
            Ok(()) => {}
            Err(error) => {
                let cancelled = error.kind == ErrorKind::Cancelled;
                self.add_message(Message {
                    kind: match cancelled {
                        true => MessageKind::Info,
                        false => MessageKind::Error,
                    },
                    source: (!cancelled).then(|| source(&error)),
                    text: error.message.into(),
                });
                if !cancelled || self.results.is_empty() {
                    self.suggest(Shown::Messages);
                }
            }
        }
        cx.notify();
    }

    fn add_result(&mut self, result: ResultTable, window: &mut Window, cx: &mut Context<Self>) {
        self.results.push(cx.new(|cx| {
            TableState::new(result, window, cx)
                .col_movable(false)
                .sortable(false)
        }));
        self.suggest(Shown::Result(0));
    }

    fn fill(&self, cx: &mut Context<Self>, add: impl FnOnce(&mut ResultTable) -> bool) {
        if let Some(result) = self.results.last() {
            result.update(cx, |table, cx| {
                if add(table.delegate_mut()) {
                    table.refresh(cx);
                }
                cx.notify();
            });
        }
    }

    fn add_message(&mut self, message: Message) {
        let end = self.messages.len();
        self.messages.push(message);
        self.message_list.splice(end..end, 1);
    }

    fn note(&mut self, text: String) {
        self.add_message(Message {
            kind: MessageKind::Info,
            source: None,
            text: text.into(),
        });
    }

    fn suggest(&mut self, shown: Shown) {
        if !self.picked {
            self.shown = shown;
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // There is a tab for results before there are any.
        let results = self.results.len().max(1);
        let selected = match self.shown {
            Shown::Result(index) => index,
            Shown::Messages => results,
        };
        let titles = (1..=results).map(|number| match results {
            1 => SharedString::from("Results"),
            _ => format!("Result {number}").into(),
        });
        TabBar::new("output-tabs")
            .underline()
            .small()
            .px_2()
            .menu(results > TABS_WITHOUT_MENU)
            .selected_index(selected)
            .on_click(cx.listener(move |this, index: &usize, _, cx| {
                this.picked = true;
                this.shown = match *index < results {
                    true => Shown::Result(*index),
                    false => Shown::Messages,
                };
                cx.notify();
            }))
            .children(
                titles
                    .chain(["Messages".into()])
                    .map(|title| Tab::new().label(title)),
            )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = matches!(self.status, Status::Running { .. });
        let placeholder = match self.shown {
            Shown::Result(index) => match self.results.get(index) {
                Some(result) => {
                    return DataTable::new(result)
                        .small()
                        .bordered(false)
                        .accessibility_label(format!("Result {}", index + 1))
                        .into_any_element();
                }
                None if running => "Waiting for results.",
                None if matches!(self.status, Status::Idle) => "Run a query to see its results.",
                None => "This query returned no results.",
            },
            Shown::Messages if !self.messages.is_empty() => {
                return list(
                    self.message_list.clone(),
                    cx.processor(|this, index, _, cx| this.render_message(index, cx)),
                )
                .size_full()
                .py_2()
                .into_any_element();
            }
            Shown::Messages => "Server messages will appear here.",
        };
        div()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(placeholder)
            .into_any_element()
    }

    fn render_message(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(message) = self.messages.get(index) else {
            return div().into_any_element();
        };
        let text = match &message.source {
            Some(source) => format!("{source}: {}", message.text).into(),
            None => message.text.clone(),
        };
        div()
            .id(("message", index))
            .role(gpui_kit::Role::ListItem)
            .aria_label(text.clone())
            .test_support()
            .px_3()
            .py_0p5()
            .text_sm()
            .when(message.kind == MessageKind::Error, |this| {
                this.text_color(cx.theme().danger)
            })
            .child(text)
            .into_any_element()
    }

    /// How the run is going or went, for example `Completed · 3 rows · 0.52 s`.
    fn summary(&self) -> Option<String> {
        let (state, time) = match self.status {
            Status::Idle => return None,
            Status::Running {
                phase: Phase::Connecting,
                ..
            } => return Some(Phase::Connecting.name().into()),
            Status::Running { phase, since } => {
                (phase.name(), format!("{} s", since.elapsed().as_secs()))
            }
            Status::Ended { how, after } => (how, duration(after)),
        };
        let rows = match (self.results.len(), self.rows) {
            (0, _) => String::new(),
            (1, 1) => " · 1 row".into(),
            (1, rows) => format!(" · {} rows", count(rows)),
            (results, rows) => format!(" · {} rows in {results} results", count(rows)),
        };
        Some(format!("{state}{rows} · {time}"))
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let summary = SharedString::from(self.summary()?);
        let limit = self.row_limit.map(|limit| {
            let text = limit_text(limit);
            // The driver reads on, so that the statements that follow still run.
            match self.status {
                Status::Running { .. } => format!("{text} The query is still running."),
                _ => text,
            }
        });
        let label = match &limit {
            Some(limit) => format!("{summary}. {limit}").into(),
            None => summary.clone(),
        };
        Some(
            h_flex()
                .id("query-status")
                .role(gpui_kit::Role::Status)
                .aria_label(label)
                .test_support()
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_2()
                .text_xs()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_color(cx.theme().muted_foreground)
                .when(matches!(self.status, Status::Running { .. }), |this| {
                    this.child(Spinner::new().xsmall())
                })
                .child(summary)
                .children(limit.map(|limit| div().text_color(cx.theme().warning).child(limit))),
        )
    }
}

impl Render for Output {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().child(self.render_content(cx)))
            .children(self.render_status(cx))
    }
}

fn source(error: &DriverError) -> SharedString {
    let code = error.code.map(|code| format!(" {code}"));
    let line = error.line.map(|line| format!(", line {line}"));
    format!(
        "Error{}{}",
        code.unwrap_or_default(),
        line.unwrap_or_default()
    )
    .into()
}

fn limit_text(limit: usize) -> String {
    format!("Only the first {} rows are shown.", count(limit))
}

fn count(number: usize) -> String {
    RowCount::Exact(number as u64).to_string()
}

fn duration(time: Duration) -> String {
    match time.as_secs() {
        seconds @ 60.. => format!("{} min {:02} s", seconds / 60, seconds % 60),
        _ => format!("{:.2} s", time.as_secs_f64()),
    }
}
