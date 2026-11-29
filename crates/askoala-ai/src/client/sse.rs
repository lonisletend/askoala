//! Lightweight Server-Sent Events (SSE) line reader.

use std::{
    io::BufRead,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Reads SSE events from `reader`, invoking `on_event` for each dispatched
/// event until EOF, cancellation, or `on_event` returning `false`.
///
/// # Errors
///
/// Returns an I/O error if reading fails before cancellation.
pub fn read_sse<R: BufRead>(
    mut reader: R,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(SseEvent) -> bool,
) -> std::io::Result<()> {
    let mut line = String::new();
    let mut current_event: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();

    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            if !data_lines.is_empty() {
                let _ = on_event(SseEvent {
                    event: current_event.take(),
                    data: data_lines.join("\n"),
                });
            }
            return Ok(());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if data_lines.is_empty() {
                current_event = None;
            } else {
                let event = SseEvent {
                    event: current_event.take(),
                    data: std::mem::take(&mut data_lines).join("\n"),
                };
                if !on_event(event) {
                    return Ok(());
                }
            }
            continue;
        }
        if trimmed.starts_with(':') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("event:") {
            current_event = Some(rest.trim().to_owned());
        } else if let Some(rest) = trimmed.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest);
            data_lines.push(value.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::{SseEvent, read_sse};

    #[test]
    fn parses_named_and_multiline_events() {
        let payload = b": comment\nevent: delta\ndata: {\"a\":1}\n\ndata: line1\ndata: line2\n\n";
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        read_sse(&payload[..], &cancel, |event| {
            events.push(event);
            true
        })
        .unwrap();
        assert_eq!(
            events,
            [
                SseEvent {
                    event: Some("delta".to_owned()),
                    data: "{\"a\":1}".to_owned(),
                },
                SseEvent {
                    event: None,
                    data: "line1\nline2".to_owned(),
                },
            ]
        );
    }
}
