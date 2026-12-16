// SPDX-License-Identifier: AGPL-3.0-or-later

use std::io::{self, Read, Write};

use crossbeam_channel::Sender;
use fsl_foundation::source::MAX_SOURCE_BYTES;
use ix_trace_rs::implements;
use lsp_types::notification::Notification as LspNotification;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use weavatrix_lsp_wire::{
    Decoder, Encoder, ErrorObject, ErrorResponse, JsonRpcCodec, JsonRpcDecodeError, JsonRpcMessage,
    Limits, Notification, Params, RequestId, ResponseId, SuccessResponse,
};

pub(crate) const MAX_DOCUMENT_BYTES: usize = 2 * MAX_SOURCE_BYTES;
pub(crate) const INCOMING_QUEUE: usize = 8;
const MAX_ID_BYTES: usize = 4096;
const MAX_JSON_BYTES_PER_BYTE: usize = 6;
const FAILURE_ENVELOPE_RESERVE: usize = MAX_ID_BYTES * MAX_JSON_BYTES_PER_BYTE + 256;
const MAX_FRAME_BYTES: usize = MAX_DOCUMENT_BYTES * MAX_JSON_BYTES_PER_BYTE + 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorCode {
    Parse,
    InvalidRequest,
    UnknownMethod,
    InvalidParams,
    NotInitialized,
    RequestCancelled,
    Stale,
    RequestFailed,
}

impl ErrorCode {
    fn number(self) -> i32 {
        use lsp_types::error_codes::{
            CONTENT_MODIFIED, REQUEST_CANCELLED, REQUEST_FAILED, SERVER_NOT_INITIALIZED,
        };

        let code = match self {
            Self::Parse => -32700,
            Self::InvalidRequest => -32600,
            Self::UnknownMethod => -32601,
            Self::InvalidParams => -32602,
            Self::NotInitialized => SERVER_NOT_INITIALIZED,
            Self::RequestCancelled => REQUEST_CANCELLED,
            Self::Stale => CONTENT_MODIFIED,
            Self::RequestFailed => REQUEST_FAILED,
        };
        i32::try_from(code).expect("JSON-RPC and LSP error codes fit their wire integer")
    }
}

#[derive(Debug)]
pub(crate) struct RpcError {
    pub(crate) code: ErrorCode,
    pub(crate) message: String,
}

impl RpcError {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Input {
    Message(JsonRpcMessage),
    Malformed(RpcError),
    Fatal(String),
}

fn limits() -> Limits {
    Limits::new(
        4096,
        1024,
        16,
        MAX_FRAME_BYTES,
        MAX_FRAME_BYTES + FAILURE_ENVELOPE_RESERVE,
    )
    .expect("the language server limits admit the reserved error envelope")
}

#[implements("FR-032-AC-1", "FR-032-AC-9")]
pub(crate) fn read_frames(mut input: impl Read, sender: &Sender<Input>) {
    let codec = JsonRpcCodec::new(limits());
    let mut decoder = Decoder::new(limits());
    let mut buffer = [0; 8192];
    loop {
        let used = match input.read(&mut buffer) {
            Ok(0) => {
                if let Err(error) = decoder.finish() {
                    let _ = sender.send(Input::Fatal(error.to_string()));
                }
                return;
            }
            Ok(used) => used,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _ = sender.send(Input::Fatal(error.to_string()));
                return;
            }
        };
        let mut connected = true;
        let result = decoder.push(&buffer[..used], |body| {
            if connected {
                connected = sender.send(decode(codec, body)).is_ok();
            }
        });
        if !connected {
            return;
        }
        if let Err(error) = result {
            let _ = sender.send(Input::Fatal(error.to_string()));
            return;
        }
    }
}

#[implements("FR-032-AC-9")]
fn decode(codec: JsonRpcCodec, body: &[u8]) -> Input {
    match codec.decode(body) {
        Ok(JsonRpcMessage::Request(request)) if !admitted_id(&request.id) => {
            Input::Malformed(RpcError::new(
                ErrorCode::InvalidRequest,
                "Request ID exceeds the language server limit",
            ))
        }
        Ok(message) => Input::Message(message),
        Err(JsonRpcDecodeError::InvalidJson { .. } | JsonRpcDecodeError::InvalidUtf8 { .. }) => {
            Input::Malformed(RpcError::new(ErrorCode::Parse, "Parse error"))
        }
        Err(_) => Input::Malformed(RpcError::new(
            ErrorCode::InvalidRequest,
            "Invalid request envelope",
        )),
    }
}

fn admitted_id(id: &RequestId) -> bool {
    match id {
        RequestId::Integer(_) => true,
        RequestId::String(id) => id.len() <= MAX_ID_BYTES,
    }
}

#[implements("FR-032-AC-9")]
pub(crate) fn params<T: DeserializeOwned + Serialize>(raw: Option<&Params>) -> Result<T, RpcError> {
    let invalid = || RpcError::new(ErrorCode::InvalidParams, "Invalid method parameters");
    let raw = raw.ok_or_else(invalid)?.value().as_str();
    if !raw.trim_start().starts_with('{') {
        return Err(invalid());
    }
    // Decode the original text so duplicate named fields still fail in Serde.
    let parsed = serde_json::from_str(raw).map_err(|_| invalid())?;
    if raw.as_bytes().contains(&b'[') {
        let input = serde_json::from_str(raw).map_err(|_| invalid())?;
        check_named_objects(&input, &parsed).map_err(|_| invalid())?;
    }
    Ok(parsed)
}

pub(crate) fn check_named_objects(input: &Value, parsed: &impl Serialize) -> Result<(), ()> {
    // A typed named structure serializes as an object even if Serde accepted a
    // positional array for it. Ignore unknown members and preserve real lists
    // such as contentChanges and positionEncodings.
    fn has_positional_object(input: &Value, typed: &Value) -> bool {
        match (input, typed) {
            (Value::Array(_), Value::Object(_)) => true,
            (Value::Array(input), Value::Array(typed)) => input
                .iter()
                .zip(typed)
                .any(|(input, typed)| has_positional_object(input, typed)),
            (Value::Object(input), Value::Object(typed)) => input.iter().any(|(name, input)| {
                typed
                    .get(name)
                    .is_some_and(|typed| has_positional_object(input, typed))
            }),
            _ => false,
        }
    }

    let typed = serde_json::to_value(parsed).map_err(|_| ())?;
    if has_positional_object(input, &typed) {
        return Err(());
    }
    Ok(())
}

pub(crate) struct Output<W> {
    writer: W,
    codec: JsonRpcCodec,
    encoder: Encoder,
}

impl<W: Write> Output<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self {
            writer,
            codec: JsonRpcCodec::new(limits()),
            encoder: Encoder::new(limits()),
        }
    }

    #[implements("FR-032-AC-1", "FR-032-AC-9")]
    pub(crate) fn reply<T: Serialize>(&mut self, id: RequestId, result: &T) -> io::Result<()> {
        let id = ResponseId::Request(id);
        let response = self
            .codec
            .value_from_serializable(result)
            .ok()
            .and_then(|result| {
                self.codec
                    .encode(&JsonRpcMessage::SuccessResponse(SuccessResponse {
                        id: id.clone(),
                        result,
                    }))
                    .ok()
            });
        match response {
            Some(body) => self.write(&body),
            None => self.failure(
                id,
                RpcError::new(
                    ErrorCode::RequestFailed,
                    "Response exceeds the language server limit",
                ),
            ),
        }
    }

    #[implements("FR-032-AC-1", "FR-032-AC-9")]
    pub(crate) fn failure(&mut self, id: ResponseId, error: RpcError) -> io::Result<()> {
        let code = error.code.number();
        let response = |message| {
            JsonRpcMessage::ErrorResponse(ErrorResponse {
                id: id.clone(),
                error: ErrorObject {
                    code,
                    message,
                    data: None,
                },
            })
        };
        let body = self
            .codec
            .encode(&response(error.message))
            .or_else(|_| {
                self.codec
                    .encode(&response("Language server request failed".into()))
            })
            .map_err(io::Error::other)?;
        self.write(&body)
    }

    pub(crate) fn notify<N: LspNotification>(&mut self, params: &N::Params) -> io::Result<bool> {
        let Some(body) = self
            .codec
            .value_from_serializable(params)
            .ok()
            .and_then(|value| Params::try_from(value).ok())
            .and_then(|params| {
                self.codec
                    .encode(&JsonRpcMessage::Notification(Notification {
                        method: N::METHOD.into(),
                        params: Some(params),
                    }))
                    .ok()
            })
        else {
            return Ok(false);
        };
        self.write(&body)?;
        Ok(true)
    }

    fn write(&mut self, body: &[u8]) -> io::Result<()> {
        self.encoder
            .write_frame(&mut self.writer, body)
            .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use crossbeam_channel::bounded;
    use ix_trace_rs::trace;
    use serde_json::Value;

    use super::*;

    #[trace("FR-032-AC-1", "FR-032-AC-9")]
    #[test]
    fn oversized_value_and_envelope_keep_the_largest_id_and_allow_later_packets() {
        let test_limits = Limits::new(
            512,
            128,
            8,
            FAILURE_ENVELOPE_RESERVE + 2048,
            FAILURE_ENVELOPE_RESERVE + 2048,
        )
        .unwrap();
        let mut writer = Output {
            writer: Vec::new(),
            codec: JsonRpcCodec::new(test_limits),
            encoder: Encoder::new(test_limits),
        };
        let id = "\0".repeat(MAX_ID_BYTES);
        for size in [
            test_limits.max_outbound_bytes(),
            test_limits.max_outbound_bytes() / 2,
        ] {
            writer
                .reply(RequestId::String(id.clone()), &"x".repeat(size))
                .unwrap();
        }
        writer.reply(RequestId::Integer(7), &true).unwrap();
        let mut packets = Vec::new();
        Decoder::new(test_limits)
            .push(&writer.writer, |body| {
                packets.push(serde_json::from_slice::<Value>(body).unwrap())
            })
            .unwrap();
        assert_eq!(packets.len(), 3);
        for packet in &packets[..2] {
            assert_eq!(packet["id"], id);
            assert_eq!(packet["error"]["code"], -32803);
        }
        assert_eq!(packets[2]["id"], 7);
        assert_eq!(packets[2]["result"], true);
    }

    #[trace("FR-032-AC-1", "FR-032-AC-9")]
    #[test]
    fn the_reader_forwards_a_complete_frame_before_same_read_poison() {
        let mut bytes = Encoder::new(limits())
            .encode(br#"{"jsonrpc":"2.0","id":5,"method":"unknown"}"#)
            .unwrap();
        bytes.extend_from_slice(b"Content-Length: bad\r\n\r\n");
        let (sender, receiver) = bounded(INCOMING_QUEUE);
        read_frames(bytes.as_slice(), &sender);
        assert!(
            matches!(receiver.try_recv().unwrap(), Input::Message(JsonRpcMessage::Request(request)) if request.id == RequestId::Integer(5))
        );
        assert!(matches!(receiver.try_recv().unwrap(), Input::Fatal(_)));
        assert!(receiver.try_recv().is_err());
    }
}
