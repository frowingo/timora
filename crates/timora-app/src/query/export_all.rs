//! Exports a result of which only the first rows are loaded. The query runs
//! again on the session of the tab, and its rows go straight to the file. See
//! `docs/decisions/0008-exporting-all-rows.md`.

use gpui_kit::{
    AppContext as _, Context, ParentElement as _, SharedString, Task, Window,
    component::{
        WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::DialogFooter,
    },
    prelude::FluentBuilder as _,
};
use timora_core::{
    DatabaseKind, Document, DriverError, ErrorKind, Event, EventKind, QueryEvent, QueryRequest,
    RequestHandle, Row,
};
use tokio::sync::mpsc;

use super::{
    export::{Complete, Unfinished, Writer},
    output::{ExportEnd, Exporting, ResultToExport, ask_for_path, request_units, source},
    result::{Items, column_names},
    tab::QueryTab,
};

/// Batches of rows that wait for the disk. A slow disk slows down the server.
const WAITING: usize = 4;

/// What a run sent to the server, to be able to repeat it on the same session.
#[derive(Clone)]
pub(super) struct Sent {
    pub kind: DatabaseKind,
    pub text: String,
    /// The one it started on.
    pub database: Option<String>,
    /// The one it was for, if it does not name it.
    pub table: Option<String>,
}

pub(super) struct FullExport {
    result: usize,
    items: Items,
    names: Vec<String>,
    sent: Sent,
    /// `None` until the user has chosen a file.
    request: Option<RequestHandle>,
    to_file: Option<mpsc::Sender<ForFile>>,
    /// The query has returned the result.
    found: bool,
    rows: usize,
    pub cancelling: bool,
    _task: Task<()>,
}

pub(super) enum ForFile {
    Rows(Vec<Row>),
    Documents(Vec<Document>),
    /// Without this the rows are not complete.
    End,
}

/// Something that has to wait until the disk keeps up.
pub(super) type Delivery = (mpsc::Sender<ForFile>, ForFile);

impl QueryTab {
    /// Exports all rows of a result that has more than are loaded.
    pub(super) fn export_all(
        &mut self,
        what: ResultToExport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_running() {
            return;
        }
        let Some(sent) = self.sent() else {
            let why = match what.is_cut {
                true => {
                    "Only the start of some long values is loaded, and the session of the query \
                     has ended. To export all of them, run the query again first."
                }
                false => {
                    "The query returned more rows, but its session has ended, so they can’t be \
                     loaded any more. To export all rows, run the query again first."
                }
            };
            self.output.update(cx, |output, cx| {
                output.confirm(what, why.into(), window, cx)
            });
            return;
        };
        let connections = self.connections.read(cx);
        let only_reads = connections.only_reads(sent.kind, &sent.text);
        let can = connections.capabilities(sent.kind);
        let is_charged = can.is_some_and(|can| can.charges_for_queries);
        if only_reads && !is_charged {
            self.start_full_export(what, sent, cx);
            return;
        }

        let (tab, loaded) = (cx.weak_entity(), what.part.count());
        let cut = match what.is_cut {
            true => " and only the start of long values",
            false => "",
        };
        let charge = self.output.read(cx).charge().unwrap_or_default();
        let charged = format!(
            "To export everything, Timora has to run the query again and read to the end, and \
             {} charges for that. The {loaded} shown used {}. You can also export only those.",
            sent.kind,
            request_units(charge),
        );
        let may_change = format!(
            "To export all rows, Timora has to run the query again. This query may do more than \
             read. Changes it makes, such as inserting rows, would be made a second time. You can \
             also export only the {loaded} shown{cut}."
        );
        let text = SharedString::from(match only_reads {
            true => charged,
            false => may_change,
        });
        window.open_alert_dialog(cx, move |alert, _, _| {
            let on_click = |run_again: bool| {
                let (tab, what, sent) = (tab.clone(), what.clone(), sent.clone());
                move |_: &_, window: &mut Window, cx: &mut _| {
                    window.close_dialog(cx);
                    let (what, sent) = (what.clone(), sent.clone());
                    // Fails only when the tab was closed.
                    let _ = tab.update(cx, |tab, cx| match run_again {
                        true => tab.start_full_export(what, sent, cx),
                        false => tab
                            .output
                            .update(cx, |output, cx| output.export_loaded(what, cx)),
                    });
                }
            };
            alert
                .title("Run the query again?")
                .description(text.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cancel")
                                .outline()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("export-loaded")
                                .outline()
                                .label(format!("Export {loaded}"))
                                .on_click(on_click(false)),
                        )
                        .child(
                            Button::new("run-again")
                                .map(|button| match only_reads {
                                    true => button.primary(),
                                    false => button.danger(),
                                })
                                .label("Run Again")
                                .on_click(on_click(true)),
                        ),
                )
        });
    }

    fn start_full_export(&mut self, what: ResultToExport, sent: Sent, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let ResultToExport { index, part, .. } = &what;
        let (index, names, items) = (*index, part.names.clone(), part.items);
        let chosen = ask_for_path(&what, cx);
        // The fields of later documents are not known yet.
        let columns = (items == Items::Rows).then(|| names.clone());
        let unfinished = cx.default_global::<Unfinished>().clone();
        let task = cx.spawn(async move |this, cx| {
            let ended = async {
                let Some(path) = chosen.await? else {
                    return Ok(None);
                };
                // Before asking the server, to find out early if it cannot work.
                let writer = cx.background_spawn(async move {
                    Writer::new(columns.as_deref(), &path, what.kind, &unfinished)
                });
                let writer = writer.await?;
                let (to_file, rows) = mpsc::channel(WAITING);
                let asked = this.update(cx, |this, cx| this.ask_for_rows(to_file, cx));
                asked.map_err(|_| String::new())??;
                let complete = cx.background_spawn(write(writer, rows)).await?;
                // A step of its own: a cancelled export never gets here.
                cx.background_spawn(async move { complete.put_in_place() })
                    .await
                    .map(Some)
            };
            let ended = ended.await;
            let _ = this.update(cx, |this, cx| this.end_export(ended, cx));
        });
        self.output
            .update(cx, |output, _| output.charge_export(None));
        self.export = Some(FullExport {
            result: index,
            items,
            names,
            sent,
            request: None,
            to_file: None,
            found: false,
            rows: 0,
            cancelling: false,
            _task: task,
        });
        self.show_export(cx);
    }

    fn ask_for_rows(
        &mut self,
        to_file: mpsc::Sender<ForFile>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        // It can have ended while the user was choosing a file.
        let same_session = self.sent().is_some();
        let session = self.link.as_ref().and_then(|link| link.session.as_ref());
        let (Some(export), Some(session), true) = (&mut self.export, session, same_session) else {
            return Err("The session of the query has ended. Run the query again first.".into());
        };
        let Sent {
            text,
            database,
            table,
            ..
        } = export.sent.clone();
        let query = QueryRequest {
            table,
            ..QueryRequest::complete(text, export.result, database)
        };
        export.request = Some(session.run_query(query));
        export.to_file = Some(to_file);
        self.show_export(cx);
        Ok(())
    }

    /// Takes the events of the running export and gives back all others.
    pub(super) fn receive_export(
        &mut self,
        event: Event,
        cx: &mut Context<Self>,
    ) -> Result<Option<Delivery>, Event> {
        let Some(export) = &mut self.export else {
            return Err(event);
        };
        if export.request.as_ref().map(RequestHandle::id) != Some(event.request) {
            return Err(event);
        }
        let (mut names, mut what) = (None, None);
        match event.kind {
            // Belongs to the session and not to the export.
            EventKind::DatabaseChanged(_) => return Err(event),
            EventKind::Query(QueryEvent::TableStarted(columns)) => {
                names = Some(column_names(columns));
            }
            // Documents can have other fields than the first time.
            EventKind::Query(QueryEvent::DocumentsStarted) => names = Some(export.names.clone()),
            EventKind::Query(QueryEvent::Rows(rows)) => what = Some(ForFile::Rows(rows)),
            EventKind::Query(QueryEvent::Documents(documents)) => {
                what = Some(ForFile::Documents(documents));
            }
            // Messages were shown when the query ran first.
            EventKind::Query(QueryEvent::Charged(units)) => {
                self.output
                    .update(cx, |output, _| output.charge_export(Some(units)));
            }
            EventKind::Query(_) => {}
            EventKind::Finished(Err(error)) => {
                self.fail_export(error, cx);
                return Ok(None);
            }
            EventKind::Finished(Ok(_)) if !export.found => {
                let text = "The query did not return this result when it ran again.";
                self.end_export(Err(text.into()), cx);
                return Ok(None);
            }
            EventKind::Finished(Ok(_)) => {
                export.request = None;
                what = Some(ForFile::End);
            }
        }
        if let Some(names) = names {
            export.found = true;
            if names != export.names {
                let text = "The query returned other columns when it ran again.";
                self.end_export(Err(text.into()), cx);
                return Ok(None);
            }
        }
        export.rows += match &what {
            Some(ForFile::Rows(rows)) => rows.len(),
            Some(ForFile::Documents(documents)) => documents.len(),
            Some(ForFile::End) | None => 0,
        };
        let delivery = export.to_file.clone().zip(what);
        self.show_export(cx);
        Ok(delivery)
    }

    /// Stops the export and leaves nothing behind.
    pub(super) fn cancel_export(&mut self, cx: &mut Context<Self>) {
        let Some(export) = &mut self.export else {
            return;
        };
        match &export.request {
            // Ends when the server confirms.
            Some(request) => {
                request.cancel();
                export.cancelling = true;
                self.show_export(cx);
            }
            None => self.end_export(Ok(None), cx),
        }
    }

    pub(super) fn fail_export(&mut self, error: DriverError, cx: &mut Context<Self>) {
        let ended = match error.kind {
            ErrorKind::Cancelled => Ok(None),
            ErrorKind::Server => Err(format!(
                "{}: {}",
                source(error.code, error.line),
                error.message
            )),
            _ => Err(error.message),
        };
        self.end_export(ended, cx);
    }

    /// `None` if the user cancelled. Dropping the export stops what is left of
    /// it, on the server and on the disk.
    pub(super) fn end_export(&mut self, ended: ExportEnd, cx: &mut Context<Self>) {
        if self.export.take().is_some() {
            self.output
                .update(cx, |output, cx| output.end_export(ended, cx));
            self.list_databases(cx);
            cx.notify();
        }
    }

    fn show_export(&self, cx: &mut Context<Self>) {
        let Some(export) = &self.export else {
            return;
        };
        let progress = match (&export.to_file, export.cancelling) {
            (None, _) => Exporting::Choosing,
            (_, true) => Exporting::Cancelling,
            _ => Exporting::Items(export.items, export.rows),
        };
        self.output
            .update(cx, |output, cx| output.show_export(progress, cx));
        cx.notify();
    }
}

async fn write(mut writer: Writer, mut rows: mpsc::Receiver<ForFile>) -> Result<Complete, String> {
    loop {
        match rows.recv().await {
            Some(ForFile::Rows(rows)) => writer.add(rows.iter().map(Vec::as_slice))?,
            Some(ForFile::Documents(documents)) => writer.add_documents(documents.iter())?,
            Some(ForFile::End) => return writer.complete(),
            None => return Err("The query was interrupted.".into()),
        }
    }
}
