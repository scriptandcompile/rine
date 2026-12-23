use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::frame;
use crate::{DevEvent, QueryAnswer, StateAnswer, StateQuery};

/// Sends DevEvents to the rine-dev dashboard over a Unix domain socket.
pub struct DevSender {
    stream: UnixStream,
}

/// What a run answers an inbound query frame with: the typed answer, or a
/// typed refusal naming why the run cannot answer (issue #73, roadmap
/// R8b).
pub type QueryHandler = Arc<dyn Fn(StateQuery) -> Result<StateAnswer, String> + Send + Sync>;

impl DevSender {
    /// Connect to a listening rine-dev socket.
    ///
    /// Retries with exponential backoff for up to ~2s to give
    /// rine-dev time to bind the socket after being spawned.
    pub fn connect(socket_path: &Path) -> io::Result<Self> {
        let mut delay = Duration::from_millis(50);
        let max_total = Duration::from_secs(2);
        let start = std::time::Instant::now();

        loop {
            match UnixStream::connect(socket_path) {
                Ok(stream) => return Ok(Self { stream }),
                Err(e) if start.elapsed() < max_total => {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_millis(500));
                    if start.elapsed() >= max_total {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Send a single event (length-prefixed JSON).
    pub fn send(&mut self, event: &DevEvent) -> io::Result<()> {
        let json =
            serde_json::to_vec(event).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        frame::write_frame(&mut self.stream, &json)?;
        self.stream.flush()
    }

    /// Send one frame of any kind (length-prefixed JSON): the answer
    /// half of the query lane rides the very socket the events stream on,
    /// so an answer frame lands between the event rows around it.
    fn send_frame(&mut self, frame: &impl Serialize) -> io::Result<()> {
        let json =
            serde_json::to_vec(frame).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        frame::write_frame(&mut self.stream, &json)?;
        self.stream.flush()
    }

    /// Grows a query reader beside a sender the run shares: every query
    /// frame the peer writes becomes an answer frame written back through
    /// `outbound`, interleaved with the events other threads send it
    /// (issue #73, roadmap R8b). The reader ends with the connection, so
    /// the answers end where the run's write-half shutdown closes them.
    pub fn spawn_query_reader(
        outbound: &Arc<Mutex<DevSender>>,
        handler: QueryHandler,
    ) -> io::Result<()> {
        let mut read = {
            let sender = outbound
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            sender.stream.try_clone()?
        };
        let outbound = Arc::clone(outbound);
        std::thread::Builder::new()
            .name("rine-dev-query-reader".to_owned())
            .spawn(move || {
                while let Ok(bytes) = frame::read_frame(&mut read) {
                    let Some(answer) = answer_query(&bytes, &handler) else {
                        continue;
                    };
                    let mut sender = outbound
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if sender.send_frame(&answer).is_err() {
                        break;
                    }
                }
            })?;
        Ok(())
    }

    /// Shut down the write half of the socket so the receiver sees a
    /// clean EOF after reading all buffered data.
    pub fn shutdown(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
    }
}

/// Turn one query frame's bytes into its answer frame: a query the wire
/// cannot parse comes back typed-refused, naming its kind, and a handler
/// that cannot answer a parsed query comes back the same way — never a
/// dropped connection or a hang (issue #73, roadmap R8b). A frame without
/// an identity to answer carries no answer at all.
fn answer_query(bytes: &[u8], handler: &QueryHandler) -> Option<QueryAnswer> {
    let frame: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let id = frame.get("id").and_then(serde_json::Value::as_u64)?;
    let query = frame.get("query")?.clone();
    let kind = query
        .get("query")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some(match serde_json::from_value::<StateQuery>(query) {
        Ok(query) => match handler(query) {
            Ok(answer) => QueryAnswer::Answer { id, answer },
            Err(reason) => QueryAnswer::Refused {
                id,
                query: kind,
                reason,
            },
        },
        Err(e) => QueryAnswer::Refused {
            id,
            query: kind,
            reason: e.to_string(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ChildRow, ChildrenAnswer, GdiObjectRow, GdiObjectsAnswer, HandleRow, HandleTableAnswer,
        QueryFrame, RegionMapAnswer, RegionRow, TebPebAnswer, ThreadRow, ThreadsAnswer, TlsRow,
        TlsSlotsAnswer, WindowRow, WindowsAnswer,
    };

    fn region_map_handler(query: StateQuery) -> Result<StateAnswer, String> {
        match query {
            StateQuery::RegionMap { max_rows } => {
                Ok(StateAnswer::RegionMap(RegionMapAnswer::capped(
                    vec![RegionRow {
                        address: 0x1000,
                        size: 4096,
                        source: "VirtualAlloc".to_owned(),
                        // The richer record rides the row (issue #78,
                        // roadmap R8g).
                        protect: Some(0x40),
                        state: Some(0x30_00),
                        region_type: Some(0x2_0000),
                        allocation_base: Some(0x1000),
                    }],
                    max_rows,
                )))
            }
            StateQuery::HandleTable { max_rows } => {
                Ok(StateAnswer::HandleTable(HandleTableAnswer::capped(
                    vec![HandleRow {
                        handle: 0x100,
                        kind: "Event".to_owned(),
                        detail: "manual-reset".to_owned(),
                    }],
                    max_rows,
                )))
            }
            StateQuery::Threads { max_rows } => Ok(StateAnswer::Threads(ThreadsAnswer::capped(
                vec![ThreadRow {
                    thread_id: 4321,
                    handle: 0x7400_0001,
                    entry_point: 0x1400,
                    exit_code: Some(7),
                }],
                max_rows,
            ))),
            StateQuery::Children { max_rows } => Ok(StateAnswer::Children(ChildrenAnswer::capped(
                vec![ChildRow {
                    pid: 4242,
                    handle: 0x100,
                    exit_code: Some(42),
                }],
                max_rows,
            ))),
            StateQuery::TlsSlots { max_rows } => Ok(StateAnswer::TlsSlots(TlsSlotsAnswer::capped(
                vec![TlsRow { index: 3 }, TlsRow { index: 0 }],
                max_rows,
            ))),
            StateQuery::TebPeb {} => Ok(StateAnswer::TebPeb(TebPebAnswer {
                format: TebPebAnswer::FORMAT.to_owned(),
                teb: Some(0x7_0000_1000),
                peb: Some(0x7_0000_2000),
            })),
            StateQuery::Windows { max_rows } => Ok(StateAnswer::Windows(WindowsAnswer::capped(
                vec![
                    WindowRow {
                        hwnd: 0x20_0000,
                        class_name: "TestWindowClass".to_owned(),
                        title: "Test Window".to_owned(),
                        parent: None,
                    },
                    WindowRow {
                        hwnd: 0x20_0001,
                        class_name: "Button".to_owned(),
                        title: "OK".to_owned(),
                        parent: Some(0x20_0000),
                    },
                ],
                max_rows,
            ))),
            StateQuery::GdiObjects { max_rows } => {
                Ok(StateAnswer::GdiObjects(GdiObjectsAnswer::capped(
                    vec![GdiObjectRow {
                        handle: 0x1_0000,
                        kind: "GdiBitmap".to_owned(),
                        selected_by: Some(0x2_0000),
                    }],
                    max_rows,
                )))
            }
        }
    }

    fn handler() -> QueryHandler {
        Arc::new(region_map_handler)
    }

    #[test]
    fn a_query_frame_gets_the_handlers_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 7,
            query: StateQuery::RegionMap { max_rows: 4 },
        })
        .expect("the frame serializes");
        let answer =
            answer_query(&frame, &handler()).expect("the answer frame lands beside the events");
        match answer {
            QueryAnswer::Answer {
                id: 7,
                answer: StateAnswer::RegionMap(ref map),
            } => {
                assert_eq!(map.cap, 4, "the answer obeys the budget the query declared");
                assert_eq!(map.rows.len(), 1);
            }
            other => panic!("the query answers: {other:?}"),
        }
    }

    #[test]
    fn a_handle_table_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 11,
            query: StateQuery::HandleTable { max_rows: 4 },
        })
        .expect("the frame serializes");
        let answer = answer_query(&frame, &handler())
            .expect("the handle-table answer lands beside the events");
        match answer {
            QueryAnswer::Answer {
                id: 11,
                answer: StateAnswer::HandleTable(ref table),
            } => {
                assert_eq!(
                    table.cap, 4,
                    "the answer obeys the budget the query declared"
                );
                assert_eq!(table.rows.len(), 1);
                assert_eq!(
                    table.rows[0].kind, "Event",
                    "the row carries the kind the traffic spelled"
                );
            }
            other => panic!("the query answers: {other:?}"),
        }
    }

    #[test]
    fn a_threads_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 12,
            query: StateQuery::Threads { max_rows: 4 },
        })
        .expect("the frame serializes");
        let answer =
            answer_query(&frame, &handler()).expect("the threads answer lands beside the events");
        match answer {
            QueryAnswer::Answer {
                id: 12,
                answer: StateAnswer::Threads(ref threads),
            } => {
                assert_eq!(
                    threads.cap, 4,
                    "the answer obeys the budget the query declared"
                );
                assert_eq!(threads.rows.len(), 1);
                assert_eq!(
                    threads.rows[0].thread_id, 4321,
                    "the row carries the id the thread traffic named"
                );
                assert_eq!(
                    threads.rows[0].exit_code,
                    Some(7),
                    "and the exit code once the thread has one"
                );
            }
            other => panic!("the query answers: {other:?}"),
        }
    }

    #[test]
    fn a_children_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 13,
            query: StateQuery::Children { max_rows: 4 },
        })
        .expect("the frame serializes");
        let answer =
            answer_query(&frame, &handler()).expect("the children answer lands beside the events");
        match answer {
            QueryAnswer::Answer {
                id: 13,
                answer: StateAnswer::Children(ref children),
            } => {
                assert_eq!(
                    children.cap, 4,
                    "the answer obeys the budget the query declared"
                );
                assert_eq!(children.rows.len(), 1);
                assert_eq!(
                    children.rows[0].pid, 4242,
                    "the row carries the host pid the handle traffic spelled"
                );
                assert_eq!(
                    children.rows[0].exit_code,
                    Some(42),
                    "and the exit code once the child has one"
                );
            }
            other => panic!("the query answers: {other:?}"),
        }
    }

    #[test]
    fn a_tls_slots_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 14,
            query: StateQuery::TlsSlots { max_rows: 4 },
        })
        .expect("the query frame converts to JSON");
        let answer = answer_query(&frame, &handler()).expect("the tls-slots query gets its answer");
        match answer {
            QueryAnswer::Answer {
                id: 14,
                answer: StateAnswer::TlsSlots(ref slots),
            } => {
                assert_eq!(slots.cap, 4, "the answer reports the query's budget");
                assert_eq!(slots.rows.len(), 2);
                assert_eq!(
                    slots.rows[0].index, 0,
                    "the rows list the live slot indices, lowest first"
                );
            }
            other => panic!("the tls-slots query got a different answer: {other:?}"),
        }
    }

    #[test]
    fn a_fake_teb_peb_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 15,
            query: StateQuery::TebPeb {},
        })
        .expect("the query frame converts to JSON");
        let answer =
            answer_query(&frame, &handler()).expect("the fake TEB/PEB query gets its answer");
        match answer {
            QueryAnswer::Answer {
                id: 15,
                answer: StateAnswer::TebPeb(ref blocks),
            } => {
                assert_eq!(
                    blocks.teb,
                    Some(0x7_0000_1000),
                    "the answer carries the fake thread block's base"
                );
                assert_eq!(
                    blocks.peb,
                    Some(0x7_0000_2000),
                    "the answer carries the fake process block's base"
                );
            }
            other => panic!("the fake TEB/PEB query got a different answer: {other:?}"),
        }
    }

    #[test]
    fn a_windows_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 16,
            query: StateQuery::Windows { max_rows: 4 },
        })
        .expect("the query frame converts to JSON");
        let answer = answer_query(&frame, &handler()).expect("the windows query gets its answer");
        match answer {
            QueryAnswer::Answer {
                id: 16,
                answer: StateAnswer::Windows(ref windows),
            } => {
                assert_eq!(
                    windows.cap, 4,
                    "the answer obeys the budget the query declared"
                );
                assert_eq!(windows.rows.len(), 2);
                assert_eq!(
                    windows.rows[0].class_name, "TestWindowClass",
                    "the row carries the class the window traffic spelled"
                );
                assert_eq!(
                    windows.rows[1].parent,
                    Some(0x20_0000),
                    "the child row carries the parent link"
                );
            }
            other => panic!("the windows query got a different answer: {other:?}"),
        }
    }

    #[test]
    fn a_gdi_objects_query_frame_gets_its_typed_answer_back() {
        let frame = serde_json::to_vec(&QueryFrame {
            id: 17,
            query: StateQuery::GdiObjects { max_rows: 4 },
        })
        .expect("the query frame converts to JSON");
        let answer =
            answer_query(&frame, &handler()).expect("the GDI objects query gets its answer");
        match answer {
            QueryAnswer::Answer {
                id: 17,
                answer: StateAnswer::GdiObjects(ref objects),
            } => {
                assert_eq!(
                    objects.cap, 4,
                    "the answer obeys the budget the query declared"
                );
                assert_eq!(objects.rows.len(), 1);
                assert_eq!(
                    objects.rows[0].kind, "GdiBitmap",
                    "the row carries the kind the GDI traffic spelled"
                );
                assert_eq!(
                    objects.rows[0].selected_by,
                    Some(0x2_0000),
                    "the row names the device context that selects it"
                );
            }
            other => panic!("the GDI objects query got a different answer: {other:?}"),
        }
    }

    #[test]
    fn a_query_the_run_cannot_answer_comes_back_typed_refused_not_dropped() {
        let frame = serde_json::json!({ "id": 3, "query": { "query": "handle-table" } });
        let answer = answer_query(&serde_json::to_vec(&frame).unwrap(), &handler())
            .expect("the refusal lands without closing the connection");
        match answer {
            QueryAnswer::Refused {
                id: 3,
                ref query,
                ref reason,
            } => {
                assert_eq!(query, "handle-table", "the refusal names the query");
                assert!(!reason.is_empty(), "and says why the run cannot answer");
            }
            other => panic!("an unknown query comes back refused: {other:?}"),
        }
    }

    #[test]
    fn a_frame_with_no_identity_to_answer_carries_no_answer() {
        let frame = serde_json::json!({ "query": { "query": "RegionMap", "max_rows": 4 } });
        assert!(
            answer_query(&serde_json::to_vec(&frame).unwrap(), &handler()).is_none(),
            "a frame nobody can match an answer to is left on the wire"
        );
    }
}
