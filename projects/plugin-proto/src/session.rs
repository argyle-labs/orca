//! Plugin-side session state machine: the blocking serve loop a plugin process
//! runs after connecting its socket.
//!
//! Kept here (not in `plugin-toolkit`) so it stays dependency-light and
//! unit-testable over any `Read + Write` — the toolkit layer wraps [`serve`]
//! with the real `dispatch::dispatch` tool handler and a capability-backed
//! `ToolCtx`.
//!
//! ## Serial contract
//!
//! orca dispatches **one `Invoke` at a time per plugin** (the supervisor
//! enforces it). So while the handler runs, the only frames the plugin expects
//! are the [`CapResult`](Frame::CapResult)s for capabilities *it* requested (or
//! a [`Shutdown`](Frame::Shutdown)). This keeps the loop and the capability
//! round-trip a simple synchronous exchange over one socket — no per-plugin
//! read multiplexing.

use serde_json::Value;

use crate::{Frame, ProtoError, check_protocol, read_frame, write_frame};

/// Capability channel handed to the invoke handler: lets a tool call back into
/// orca for a host capability (`http.request`, `db.op`, `secret.get`, …) as a
/// synchronous round-trip on the session socket.
#[derive(Debug)]
pub struct Caps<'a, S: std::io::Read + std::io::Write> {
    stream: &'a mut S,
    next_id: &'a mut u64,
    invoke: u64,
}

impl<S: std::io::Read + std::io::Write> Caps<'_, S> {
    /// Tell the host this invoke is still alive, resetting its idle timeout.
    pub fn heartbeat(&mut self) -> Result<(), String> {
        write_frame(self.stream, &Frame::heartbeat()).map_err(|e| format!("heartbeat: {e}"))
    }

    /// Request a host capability and block until its result. `Err` carries the
    /// daemon's error message (or a session error rendered as a string).
    pub fn call(&mut self, cap: &str, args: Value) -> Result<Value, String> {
        let id = *self.next_id;
        *self.next_id = self.next_id.wrapping_add(1);
        write_frame(
            self.stream,
            &Frame::Cap {
                id,
                cap: cap.to_owned(),
                args,
                invoke: Some(self.invoke),
            },
        )
        .map_err(|e| format!("capability {cap}: send failed: {e}"))?;
        loop {
            match read_frame(self.stream).map_err(|e| format!("capability {cap}: {e}"))? {
                Some(Frame::CapResult {
                    id: rid,
                    ok,
                    value,
                    error,
                    ..
                }) if rid == id => {
                    return if ok {
                        Ok(value)
                    } else {
                        Err(error.unwrap_or_else(|| format!("capability {cap} failed")))
                    };
                }
                Some(Frame::Shutdown) => {
                    return Err(format!("capability {cap}: shutdown received"));
                }
                Some(_) => {}
                None => return Err(format!("capability {cap}: connection closed")),
            }
        }
    }

    /// Request a STREAMING host capability and drive each chunk through `on_chunk`
    /// as it arrives, blocking until the stream ends. The daemon answers the
    /// `Cap` with zero or more [`Frame::CapStreamChunk`] (each `data` passed to
    /// `on_chunk`) then one [`Frame::CapStreamEnd`]. `Ok(())` on a clean end;
    /// `Err` carries a mid-stream failure or a session error. `on_chunk`'s own
    /// `Err` aborts consumption early (the caller stops pulling; the daemon's
    /// remaining chunks are drained-and-dropped by the next exchange).
    ///
    /// Additive to [`call`](Caps::call): a one-shot capability still returns a
    /// single `CapResult`, which this method also accepts as a zero-chunk stream
    /// whose `value` is delivered as the sole chunk — so a caller can treat any
    /// capability uniformly if it wishes.
    pub fn call_stream(
        &mut self,
        cap: &str,
        args: Value,
        mut on_chunk: impl FnMut(u64, Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let id = *self.next_id;
        *self.next_id = self.next_id.wrapping_add(1);
        write_frame(
            self.stream,
            &Frame::Cap {
                id,
                cap: cap.to_owned(),
                args,
                invoke: Some(self.invoke),
            },
        )
        .map_err(|e| format!("capability {cap}: send failed: {e}"))?;
        loop {
            match read_frame(self.stream).map_err(|e| format!("capability {cap}: {e}"))? {
                Some(Frame::CapStreamChunk { id: rid, seq, data }) if rid == id => {
                    on_chunk(seq, data)?;
                }
                Some(Frame::CapStreamEnd { id: rid, ok, error }) if rid == id => {
                    return if ok {
                        Ok(())
                    } else {
                        Err(error.unwrap_or_else(|| format!("capability {cap} stream failed")))
                    };
                }
                // A one-shot daemon answered with a single CapResult: deliver its
                // value as the sole chunk, then end.
                Some(Frame::CapResult {
                    id: rid,
                    ok,
                    value,
                    error,
                    ..
                }) if rid == id => {
                    return if ok {
                        on_chunk(0, value)
                    } else {
                        Err(error.unwrap_or_else(|| format!("capability {cap} failed")))
                    };
                }
                Some(Frame::Shutdown) => {
                    return Err(format!("capability {cap}: shutdown received"));
                }
                Some(_) => {}
                None => return Err(format!("capability {cap}: connection closed")),
            }
        }
    }
}

pub fn serve<S, F>(mut stream: S, hello: &Frame, mut handler: F) -> Result<(), ProtoError>
where
    S: std::io::Read + std::io::Write,
    F: FnMut(&str, Value, &mut Caps<'_, S>) -> Result<Value, String>,
{
    if !matches!(hello, Frame::Hello { .. }) {
        return Err(ProtoError::Handshake("first frame must be Hello".into()));
    }
    write_frame(&mut stream, hello)?;

    match read_frame(&mut stream)? {
        Some(Frame::Welcome { protocol, .. }) => check_protocol(&protocol)?,
        Some(other) => {
            return Err(ProtoError::Handshake(format!(
                "expected Welcome, got {}",
                frame_kind(&other)
            )));
        }
        None => return Err(ProtoError::Handshake("closed before Welcome".into())),
    }

    let mut cap_id = 0u64;
    while let Some(frame) = read_frame(&mut stream)? {
        match frame {
            Frame::Invoke { id, tool, args, .. } => {
                let result = {
                    let mut caps = Caps {
                        stream: &mut stream,
                        next_id: &mut cap_id,
                        invoke: id,
                    };
                    handler(&tool, args, &mut caps)
                };
                let reply = match result {
                    Ok(value) => Frame::Result {
                        id,
                        ok: true,
                        value,
                        error: None,
                        error_kind: None,
                    },
                    Err(error) => Frame::Result {
                        id,
                        ok: false,
                        value: Value::Null,
                        error: Some(error),
                        error_kind: None,
                    },
                };
                write_frame(&mut stream, &reply)?;
            }
            Frame::SurfaceGet { id, name } => {
                write_frame(
                    &mut stream,
                    &Frame::Surface {
                        id,
                        ok: false,
                        body: String::new(),
                        error: Some(format!("no api surface `{name}`")),
                    },
                )?;
            }
            Frame::Shutdown => break,
            Frame::Hello { .. }
            | Frame::Welcome { .. }
            | Frame::Result { .. }
            | Frame::Cap { .. }
            | Frame::CapResult { .. }
            | Frame::CapStreamChunk { .. }
            | Frame::CapStreamEnd { .. }
            | Frame::Surface { .. }
            | Frame::Log { .. } => {}
        }
    }
    Ok(())
}

const fn frame_kind(f: &Frame) -> &'static str {
    match f {
        Frame::Hello { .. } => "Hello",
        Frame::Welcome { .. } => "Welcome",
        Frame::Invoke { .. } => "Invoke",
        Frame::Result { .. } => "Result",
        Frame::Cap { .. } => "Cap",
        Frame::CapResult { .. } => "CapResult",
        Frame::CapStreamChunk { .. } => "CapStreamChunk",
        Frame::CapStreamEnd { .. } => "CapStreamEnd",
        Frame::SurfaceGet { .. } => "SurfaceGet",
        Frame::Surface { .. } => "Surface",
        Frame::Log { .. } => "Log",
        Frame::Shutdown => "Shutdown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PROTOCOL_VERSION;
    use serde_json::json;
    use std::io::Cursor;
    use std::os::unix::net::UnixStream;
    use std::thread;

    fn hello() -> Frame {
        Frame::Hello {
            protocol: PROTOCOL_VERSION.into(),
            plugin: "test".into(),
            version: "0.0.0".into(),
            manifest: vec![],
            backends: vec![],
            schema: Value::Null,
            api_surfaces: Vec::new(),
            inventory_count: 0,
        }
    }

    struct Mock {
        read: Cursor<Vec<u8>>,
    }

    impl std::io::Read for Mock {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.read.read(b)
        }
    }

    impl std::io::Write for Mock {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn handshake(orca: &mut UnixStream, capabilities: Vec<String>) {
        let h = read_frame(orca).unwrap().unwrap();
        assert!(matches!(h, Frame::Hello { .. }));
        write_frame(
            orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities,
            },
        )
        .unwrap();
    }

    fn invoke(orca: &mut UnixStream, id: u64, tool: &str, args: Value) {
        write_frame(
            orca,
            &Frame::Invoke {
                id,
                tool: tool.into(),
                args,
                caller: None,
                call_chain: Vec::new(),
            },
        )
        .unwrap();
    }

    fn expect_result(orca: &mut UnixStream, want_id: u64, want: &Value) {
        let frame = read_frame(orca).unwrap().unwrap();
        let Frame::Result { id, ok, value, .. } = frame.clone() else {
            panic!("expected Result, got {frame:?}");
        };
        assert_eq!(id, want_id);
        assert!(ok);
        assert_eq!(&value, want);
    }

    #[test]
    fn handshake_rejects_incompatible_welcome() {
        let welcome = crate::encode(&Frame::Welcome {
            protocol: "1.0".into(),
            capabilities: vec![],
        })
        .unwrap();
        let mock = Mock {
            read: Cursor::new(welcome),
        };
        let err = serve(mock, &hello(), |_, _, _| Ok(Value::Null)).unwrap_err();
        assert!(matches!(err, ProtoError::Incompatible(_)), "{err}");
    }

    #[test]
    fn surface_get_without_surfaces_is_refused() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || serve(plugin_end, &hello(), |_, a, _| Ok(a)));
        let mut orca = orca_end;
        handshake(&mut orca, vec![]);
        write_frame(
            &mut orca,
            &Frame::SurfaceGet {
                id: 3,
                name: "pve".into(),
            },
        )
        .unwrap();
        let frame = read_frame(&mut orca).unwrap().unwrap();
        let Frame::Surface {
            id,
            ok,
            body,
            error,
        } = frame.clone()
        else {
            panic!("expected Surface, got {frame:?}");
        };
        assert_eq!((id, ok, body.as_str()), (3, false, ""));
        assert!(error.unwrap().contains("pve"));
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn full_session_invoke_and_capability() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            serve(plugin_end, &hello(), |tool, args, caps| {
                if tool == "with_cap" {
                    let got = caps.call("http.request", json!({"url": "x"}))?;
                    Ok(json!({"cap_said": got}))
                } else {
                    Ok(args)
                }
            })
        });

        let mut orca = orca_end;
        handshake(&mut orca, vec!["http.request".into()]);
        invoke(&mut orca, 1, "echo", json!({"a": 1}));
        expect_result(&mut orca, 1, &json!({"a": 1}));

        invoke(&mut orca, 2, "with_cap", Value::Null);
        let frame = read_frame(&mut orca).unwrap().unwrap();
        let Frame::Cap {
            id,
            cap,
            args,
            invoke: invoked_by,
        } = frame.clone()
        else {
            panic!("expected Cap, got {frame:?}");
        };
        assert_eq!(invoked_by, Some(2));
        assert_eq!(cap, "http.request");
        assert_eq!(args, json!({"url": "x"}));
        write_frame(
            &mut orca,
            &Frame::CapResult {
                id,
                ok: true,
                value: json!({"status": 200}),
                error: None,
                error_kind: None,
            },
        )
        .unwrap();
        expect_result(&mut orca, 2, &json!({"cap_said": {"status": 200}}));

        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }
}
