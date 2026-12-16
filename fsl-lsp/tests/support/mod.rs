// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use weavatrix_lsp_wire::{Decoder, Encoder};

const MESSAGE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Editor {
    child: Child,
    input: ChildStdin,
    output: Receiver<Result<Value, String>>,
    pending: RefCell<VecDeque<Value>>,
    last_id: u32,
}

impl Editor {
    pub(super) fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fsl-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the language server executable");
        let input = child.stdin.take().expect("server stdin is piped");
        let mut stdout = child.stdout.take().expect("server stdout is piped");
        let (sender, output) = mpsc::sync_channel(16);
        thread::spawn(move || {
            let mut decoder = Decoder::default();
            let mut buffer = [0; 8192];
            loop {
                let decoded = match stdout.read(&mut buffer) {
                    Ok(0) => decoder.finish().map_err(|error| error.to_string()),
                    Ok(count) => {
                        let result = decoder.push(&buffer[..count], |body| {
                            let packet =
                                serde_json::from_slice(body).map_err(|error| error.to_string());
                            let _ = sender.send(packet);
                        });
                        if result.is_ok() {
                            continue;
                        }
                        result.map(|_| ()).map_err(|error| error.to_string())
                    }
                    Err(error) => Err(error.to_string()),
                };
                if let Err(error) = decoded {
                    let _ = sender.send(Err(error));
                }
                break;
            }
        });
        Self {
            child,
            input,
            output,
            pending: RefCell::default(),
            last_id: 0,
        }
    }

    pub(super) fn send_frame(&mut self, body: &[u8]) {
        Encoder::default()
            .write_frame(&mut self.input, body)
            .expect("send and flush an editor packet");
    }

    pub(super) fn send_frame_with_trailing_header(&mut self, body: &[u8], header: &[u8]) {
        let mut combined = Encoder::default()
            .encode(body)
            .expect("encode complete frame");
        combined.extend_from_slice(header);
        self.input
            .write_all(&combined)
            .expect("send both frames together");
        self.input.flush().expect("flush both frames together");
    }

    fn send(&mut self, frame: &Value) {
        self.send_frame(&serde_json::to_vec(frame).expect("serialize an editor packet"));
    }

    pub(super) fn send_request(&mut self, method: &str, params: Option<Value>) -> u32 {
        self.last_id += 1;
        let id = self.last_id;
        let mut request = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if let Some(params) = params {
            request["params"] = params;
        }
        self.send(&request);
        id
    }

    pub(super) fn notify(&mut self, method: &str, params: Option<Value>) {
        let mut notification = json!({ "jsonrpc": "2.0", "method": method });
        if let Some(params) = params {
            notification["params"] = params;
        }
        self.send(&notification);
    }

    pub(super) fn read(&self) -> Value {
        if let Some(packet) = self.pending.borrow_mut().pop_front() {
            return packet;
        }
        self.output
            .recv_timeout(MESSAGE_TIMEOUT)
            .expect("server produced a packet before the deadline")
            .expect("server stdout contains framed JSON only")
    }

    pub(super) fn request(&mut self, method: &str, params: Option<Value>) -> Value {
        let id = self.send_request(method, params);
        self.find(&format!("response to {method}"), |packet| {
            packet["id"] == id
        })
    }

    pub(super) fn find(&self, expected: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let index = self.pending.borrow().iter().position(&matches);
        if let Some(index) = index {
            return self
                .pending
                .borrow_mut()
                .remove(index)
                .expect("buffered packet");
        }
        let start = Instant::now();
        loop {
            let remaining = MESSAGE_TIMEOUT
                .checked_sub(start.elapsed())
                .unwrap_or_else(|| panic!("timed out waiting for {expected}"));
            let packet = self
                .output
                .recv_timeout(remaining)
                .unwrap_or_else(|error| panic!("waiting for {expected}: {error}"))
                .expect("server stdout contains framed JSON only");
            if matches(&packet) {
                return packet;
            }
            let mut pending = self.pending.borrow_mut();
            assert!(
                pending.len() < 64,
                "too many unrelated packets waiting for {expected}"
            );
            pending.push_back(packet);
        }
    }

    pub(super) fn initialize(&mut self, capabilities: Value) -> Value {
        self.initialize_with_options(capabilities, None)
    }

    pub(super) fn initialize_with_options(
        &mut self,
        capabilities: Value,
        options: Option<Value>,
    ) -> Value {
        let mut params = json!({ "capabilities": capabilities });
        if let Some(options) = options {
            params["initializationOptions"] = options;
        }
        let reply = self.request("initialize", Some(params));
        assert!(reply.get("error").is_none(), "initialize refused: {reply}");
        self.notify("initialized", Some(json!({})));
        reply["result"]["capabilities"].clone()
    }

    pub(super) fn open(&mut self, uri: &str, version: i32, text: &str) {
        self.notify(
            "textDocument/didOpen",
            Some(json!({
                "textDocument": { "uri": uri, "languageId": "fsl", "version": version, "text": text },
            })),
        );
    }

    pub(super) fn diagnostics(&self, uri: &str, version: i32) -> Value {
        let packet = self.find("versioned publishDiagnostics", |packet| {
            packet["method"] == "textDocument/publishDiagnostics" && packet["params"]["uri"] == uri
        });
        assert_eq!(packet["params"]["version"], version, "{packet}");
        packet["params"]["diagnostics"].clone()
    }

    pub(super) fn shutdown(mut self) {
        let reply = self.request("shutdown", None);
        assert_eq!(reply.get("result"), Some(&Value::Null), "{reply}");
        self.notify("exit", None);
        self.expect_exit(true);
    }

    pub(super) fn expect_exit(mut self, successful: bool) {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("read server child status") {
                assert_eq!(status.success(), successful, "server exited {status}");
                break;
            }
            assert!(
                start.elapsed() < MESSAGE_TIMEOUT,
                "exit left the server running"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
