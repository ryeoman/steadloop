use futures_util::stream::{BoxStream, StreamExt};
use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};
use steadloop_core::{Result, SteadloopError, StreamEnvelope, StreamHello, StreamPayload};

/// A parsed frame from the Steadloop `/events/stream` SSE endpoint.
#[derive(Debug, Clone)]
pub enum SseFrame {
    Hello(StreamHello),
    Envelope(Box<StreamEnvelope>),
    KeepAlive,
}

/// Streaming SSE client reader that parses `id:`, `event:`, `data:`, and `: keepalive`
/// comments into [`SseFrame`] values across arbitrary HTTP chunk boundaries.
pub struct SseStream {
    bytes: BoxStream<'static, std::result::Result<Vec<u8>, String>>,
    buf: Vec<u8>,
    pending: VecDeque<Result<SseFrame>>,
    current_id: Option<String>,
    current_event: Option<String>,
    data_lines: Vec<String>,
    eof: bool,
}

impl SseStream {
    pub fn from_response(resp: reqwest::Response) -> Self {
        let stream = resp
            .bytes_stream()
            .map(|res| res.map(|b| b.to_vec()).map_err(|e| e.to_string()));
        Self::from_byte_stream(Box::pin(stream))
    }

    pub fn from_byte_stream(
        bytes: BoxStream<'static, std::result::Result<Vec<u8>, String>>,
    ) -> Self {
        Self {
            bytes,
            buf: Vec::new(),
            pending: VecDeque::new(),
            current_id: None,
            current_event: None,
            data_lines: Vec::new(),
            eof: false,
        }
    }

    pub async fn next(&mut self) -> Option<Result<SseFrame>> {
        futures_util::StreamExt::next(self).await
    }

    fn drain_lines(&mut self) {
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.buf.drain(..=pos).collect();
            if line_bytes.last() == Some(&b'\n') {
                line_bytes.pop();
            }
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            match String::from_utf8(line_bytes) {
                Ok(line) => self.process_line(&line),
                Err(e) => {
                    self.reset_event_buf();
                    self.pending.push_back(Err(SteadloopError::Provider(format!(
                        "invalid SSE UTF-8: {e}"
                    ))));
                }
            }
        }
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() {
            if let Some(frame) = self.flush_event() {
                self.pending.push_back(frame);
            }
            return;
        }
        if let Some(comment) = line.strip_prefix(':') {
            if comment.trim() == "keepalive" {
                self.pending.push_back(Ok(SseFrame::KeepAlive));
            }
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "id" => self.current_id = Some(value.to_string()),
            "event" => self.current_event = Some(value.to_string()),
            "data" => self.data_lines.push(value.to_string()),
            _ => {}
        }
    }

    fn reset_event_buf(&mut self) {
        self.current_id = None;
        self.current_event = None;
        self.data_lines.clear();
    }

    fn flush_event(&mut self) -> Option<Result<SseFrame>> {
        if self.data_lines.is_empty() && self.current_event.is_none() {
            self.current_id = None;
            return None;
        }
        let id = self.current_id.take();
        let event = self
            .current_event
            .take()
            .unwrap_or_else(|| "message".into());
        let data = self.data_lines.join("\n");
        self.data_lines.clear();

        Some(parse_sse_frame(id.as_deref(), &event, &data))
    }
}

impl futures_util::Stream for SseStream {
    type Item = Result<SseFrame>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Poll::Ready(Some(item));
            }
            if self.eof {
                return Poll::Ready(None);
            }
            match self.bytes.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    self.buf.extend_from_slice(&chunk);
                    self.drain_lines();
                }
                Poll::Ready(Some(Err(err))) => {
                    self.eof = true;
                    return Poll::Ready(Some(Err(SteadloopError::Provider(err))));
                }
                Poll::Ready(None) => {
                    self.eof = true;
                    if !self.buf.is_empty() {
                        let remaining = std::mem::take(&mut self.buf);
                        match String::from_utf8(remaining) {
                            Ok(line) => {
                                let trimmed = line.strip_suffix('\r').unwrap_or(&line);
                                self.process_line(trimmed);
                            }
                            Err(e) => {
                                self.pending.push_back(Err(SteadloopError::Provider(format!(
                                    "invalid SSE UTF-8: {e}"
                                ))));
                            }
                        }
                    }
                    if let Some(frame) = self.flush_event() {
                        self.pending.push_back(frame);
                    }
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

fn parse_sse_frame(id: Option<&str>, event: &str, data: &str) -> Result<SseFrame> {
    if event == "hello" {
        let hello: StreamHello = serde_json::from_str(data)
            .map_err(|e| SteadloopError::Provider(format!("invalid hello SSE payload: {e}")))?;
        return Ok(SseFrame::Hello(hello));
    }

    let raw_id = id.ok_or_else(|| {
        SteadloopError::Provider(format!("SSE event '{event}' missing id header"))
    })?;
    let (epoch, seq_str) = raw_id.split_once(':').ok_or_else(|| {
        SteadloopError::Provider(format!("invalid SSE id '{raw_id}', expected <epoch>:<seq>"))
    })?;
    let seq = seq_str
        .parse::<u64>()
        .map_err(|e| SteadloopError::Provider(format!("invalid SSE seq '{seq_str}': {e}")))?;

    let data_val: serde_json::Value = serde_json::from_str(data)
        .map_err(|e| SteadloopError::Provider(format!("invalid SSE JSON for '{event}': {e}")))?;
    let tagged = serde_json::json!({
        "event": event,
        "data": data_val,
    });
    let payload: StreamPayload = serde_json::from_value(tagged).map_err(|e| {
        SteadloopError::Provider(format!("unknown or malformed SSE payload '{event}': {e}"))
    })?;

    Ok(SseFrame::Envelope(Box::new(StreamEnvelope {
        epoch: epoch.to_string(),
        seq,
        payload,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use steadloop_core::ResyncReason;

    #[tokio::test]
    async fn parses_chunked_frames_and_keepalive_comments() {
        let chunks: Vec<std::result::Result<Vec<u8>, String>> = vec![
            Ok(b"id: ep-1:0\nevent: hello\ndata: {\"epoch\":\"ep-1\",\"current_seq\":0,".to_vec()),
            Ok(b"\"server_version\":\"0.6.0\",\"replay_count\":0,\"requires_resync\":false}\n\n"
                .to_vec()),
            Ok(b": keepalive\n\n".to_vec()),
            Ok(b"id: ep-1:5\r\nevent: resync_required\r\ndata: {\"epoch\":\"ep-1\",\"current_seq\":5,\"reason\":\"lagged\"}\r\n\r\n".to_vec()),
        ];

        let mut sse = SseStream::from_byte_stream(Box::pin(stream::iter(chunks)));
        let f1 = sse.next().await.unwrap().unwrap();
        assert!(matches!(f1, SseFrame::Hello(h) if h.epoch == "ep-1" && h.current_seq == 0));

        let f2 = sse.next().await.unwrap().unwrap();
        assert!(matches!(f2, SseFrame::KeepAlive));

        let f3 = sse.next().await.unwrap().unwrap();
        assert!(matches!(
            f3,
            SseFrame::Envelope(env)
                if env.epoch == "ep-1"
                    && env.seq == 5
                    && matches!(
                        env.payload,
                        StreamPayload::ResyncRequired(ref rr) if rr.reason == ResyncReason::Lagged
                    )
        ));

        assert!(sse.next().await.is_none());
    }
}
