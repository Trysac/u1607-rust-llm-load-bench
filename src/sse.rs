//! A small parser of server-sent events and of the messages they carry.

use serde_json::Value;

use crate::error::ErrorKind;

/// Longest event kept in memory. A longer one is a [`ErrorKind::Stream`].
const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// Splits a byte stream into the data of its events.
///
/// Lines end with a line feed, a carriage return or both, and the pieces the
/// network delivers may cut the stream anywhere, even inside a character.
#[derive(Debug, Default)]
pub(crate) struct EventReader {
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
    after_carriage_return: bool,
}

impl EventReader {
    /// Takes one byte and returns the data of the event it completes, if any.
    pub(crate) fn push(&mut self, byte: u8) -> Result<Option<Vec<u8>>, ErrorKind> {
        let second_half_of_line_end = byte == b'\n' && self.after_carriage_return;
        self.after_carriage_return = byte == b'\r';
        if second_half_of_line_end {
            return Ok(None);
        }
        if matches!(byte, b'\n' | b'\r') {
            return Ok(self.end_line());
        }
        if self.line.len() + self.data.len() >= MAX_EVENT_BYTES {
            return Err(ErrorKind::Stream);
        }
        self.line.push(byte);
        Ok(None)
    }

    /// Returns the data of an event that the end of the stream cut before its
    /// blank line.
    pub(crate) fn finish(&mut self) -> Option<Vec<u8>> {
        if !self.line.is_empty() {
            self.end_line();
        }
        self.end_line()
    }

    fn end_line(&mut self) -> Option<Vec<u8>> {
        if self.line.is_empty() {
            let data = std::mem::take(&mut self.data);
            return std::mem::take(&mut self.has_data).then_some(data);
        }
        if let Some(value) = self.line.strip_prefix(b"data:") {
            if self.has_data {
                self.data.push(b'\n');
            }
            let value = value.strip_prefix(b" ").unwrap_or(value);
            self.data.extend_from_slice(value);
            self.has_data = true;
        }
        self.line.clear();
        None
    }
}

/// What one event says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    /// The closing `[DONE]` mark.
    Done,
    /// A message of the answer.
    Message {
        /// It carries text that is not empty.
        token: bool,
        /// It carries a finish reason.
        finished: bool,
    },
}

impl Event {
    /// Reads the data of an event.
    pub(crate) fn parse(data: &[u8]) -> Result<Self, ErrorKind> {
        if data.trim_ascii() == b"[DONE]" {
            return Ok(Self::Done);
        }
        let message: Value = serde_json::from_slice(data).map_err(|_| ErrorKind::Json)?;
        if message.get("error").is_some_and(|error| !error.is_null()) {
            return Err(ErrorKind::Stream);
        }
        let token = ["/choices/0/delta/content", "/choices/0/text"]
            .iter()
            .filter_map(|path| message.pointer(path))
            .any(|text| text.as_str().is_some_and(|text| !text.is_empty()));
        let finished = message
            .pointer("/choices/0/finish_reason")
            .is_some_and(|reason| !reason.is_null());
        Ok(Self::Message { token, finished })
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, EventReader, MAX_EVENT_BYTES};
    use crate::error::ErrorKind;

    fn events(stream: &[u8]) -> Vec<String> {
        let mut reader = EventReader::default();
        let mut found = Vec::new();
        for &byte in stream {
            found.extend(reader.push(byte).expect("the event is short"));
        }
        found.extend(reader.finish());
        found
            .into_iter()
            .map(|data| String::from_utf8(data).expect("the test data is UTF-8"))
            .collect()
    }

    #[test]
    fn every_line_ending_separates_events() {
        for end in ["\n", "\r\n", "\r"] {
            let stream = format!("data: a{end}{end}: note{end}data:b{end}{end}");
            assert_eq!(events(stream.as_bytes()), ["a", "b"], "ending {end:?}");
        }
    }

    #[test]
    fn data_lines_of_one_event_are_joined() {
        assert_eq!(events(b"event: x\ndata: a\ndata:  b\n\n"), ["a\n b"]);
    }

    #[test]
    fn an_event_without_data_is_skipped() {
        assert_eq!(events(b"\n\nevent: ping\n\nid: 7\n\n"), [""; 0]);
    }

    #[test]
    fn the_end_of_the_stream_closes_the_last_event() {
        assert_eq!(events(b"data: a\n\ndata: b"), ["a", "b"]);
        assert_eq!(events(b"data: a\n\ndata: b\n"), ["a", "b"]);
    }

    #[test]
    fn an_event_over_the_limit_is_refused() {
        let mut reader = EventReader::default();
        for _ in 0..MAX_EVENT_BYTES {
            assert_eq!(reader.push(b'x'), Ok(None));
        }
        assert_eq!(reader.push(b'x'), Err(ErrorKind::Stream));
    }

    #[test]
    fn messages_are_read_from_both_endpoints() {
        let message = |token, finished| Ok(Event::Message { token, finished });
        let chat = br#"{"choices":[{"delta":{"content":"a"},"finish_reason":null}]}"#;
        assert_eq!(Event::parse(chat), message(true, false));
        let text = br#"{"choices":[{"text":"a","finish_reason":"stop"}]}"#;
        assert_eq!(Event::parse(text), message(true, true));
        let role = br#"{"choices":[{"delta":{"role":"assistant","content":""}}]}"#;
        assert_eq!(Event::parse(role), message(false, false));
        let usage = br#"{"choices":[],"usage":{"total_tokens":3}}"#;
        assert_eq!(Event::parse(usage), message(false, false));
        assert_eq!(Event::parse(b" [DONE] "), Ok(Event::Done));
    }

    #[test]
    fn errors_inside_the_stream_are_told_apart() {
        let error = br#"{"error":{"message":"overloaded"}}"#;
        assert_eq!(Event::parse(error), Err(ErrorKind::Stream));
        assert_eq!(Event::parse(b"{broken"), Err(ErrorKind::Json));
        assert_eq!(Event::parse(b"\"\xff\""), Err(ErrorKind::Json));
    }
}
