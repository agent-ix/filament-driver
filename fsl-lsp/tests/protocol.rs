// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise transport recovery, lifecycle, snapshots and wire positions in a running server.

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use ix_trace_rs::trace;
use serde_json::{json, Value};
use support::Editor;

const SOURCE: &str = include_str!("fixtures/authoring.fsl");
const URI: &str = "file:///fsl%20editor%20session.fsl";

fn cli() -> Command {
    Command::new(Path::new(env!("CARGO_BIN_EXE_fsl-lsp")).with_file_name("fsl"))
}

fn cli_check(path: &Path, text: &str) -> Value {
    fs::write(path, text).expect("write the exact CLI input");
    let outcome = cli()
        .arg("check")
        .arg(path)
        .args(["--format", "json"])
        .output()
        .expect("run the sibling fsl built from the same workspace");
    let document: Value = serde_json::from_slice(&outcome.stdout).expect("fsl check JSON outcome");
    assert_eq!(outcome.status.success(), document["category"] == "success");
    document["diagnostics"].clone()
}

fn utf16_position(text: &str, byte: usize) -> Value {
    let preceding = &text[..byte];
    let line = preceding.bytes().filter(|byte| *byte == b'\n').count();
    let line_text = preceding.rsplit('\n').next().expect("a line prefix exists");
    json!({ "line": line, "character": line_text.encode_utf16().count() })
}

fn expected_diagnostics(text: &str, cli_diagnostics: &Value) -> Vec<Value> {
    cli_diagnostics
        .as_array()
        .expect("CLI outcome contains diagnostics")
        .iter()
        .map(|diagnostic| {
            let locus = &diagnostic["locus"];
            let offset = |edge: &str| {
                let byte = match locus["kind"].as_str() {
                    Some("region") => locus[edge].as_u64(),
                    Some("located") => locus["span"][edge]["byte"].as_u64(),
                    _ if locus.is_null() => Some(0),
                    other => panic!("fixture returned an unexpected diagnostic locus {other:?}: {locus}"),
                };
                usize::try_from(byte.expect("diagnostic names an exact byte offset"))
                    .expect("diagnostic offset fits the fixture")
            };
            json!({
                "code": diagnostic["code"],
                "message": diagnostic["message"],
                "severity": 1,
                "range": { "start": utf16_position(text, offset("start")), "end": utf16_position(text, offset("end")) },
            })
        })
        .collect()
}

fn diagnostic_fields(diagnostics: &Value) -> Vec<Value> {
    diagnostics
        .as_array()
        .expect("LSP publication contains diagnostics")
        .iter()
        .map(|diagnostic| {
            json!({
                "code": diagnostic["code"],
                "message": diagnostic["message"],
                "severity": diagnostic["severity"],
                "range": diagnostic["range"],
            })
        })
        .collect()
}

fn change_text(editor: &mut Editor, uri: &str, version: i32, text: &str) {
    editor.notify(
        "textDocument/didChange",
        Some(json!({
            "textDocument": { "uri": uri, "version": version },
            "contentChanges": [{ "text": text }],
        })),
    );
}

fn request_result(editor: &mut Editor, method: &str, params: Value) -> Value {
    let reply = editor.request(method, Some(params));
    assert!(reply.get("error").is_none(), "{method}: {reply}");
    reply["result"].clone()
}

#[trace("FR-032-AC-1", "FR-032-AC-9")]
#[test]
fn lifecycle_and_recoverable_errors_preserve_the_stdio_connection() {
    let mut editor = Editor::start();
    let before = editor.request("textDocument/formatting", None);
    assert_eq!(before["error"]["code"], -32002);
    let capabilities = editor.initialize(json!({}));
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    assert_eq!(capabilities["textDocumentSync"]["openClose"], true);
    assert_eq!(capabilities["textDocumentSync"]["change"], 2);
    assert_eq!(capabilities["documentFormattingProvider"], true);

    let unknown = editor.request("textDocument/undefinedMethod", Some(json!({})));
    assert_eq!(unknown["error"]["code"], -32601);
    let bad_params = editor.request("textDocument/formatting", Some(json!({})));
    assert_eq!(bad_params["error"]["code"], -32602);

    let uri = json!({ "uri": URI });
    let formatting =
        json!({ "textDocument": uri, "options": { "tabSize": 2, "insertSpaces": true } });
    let unopened = editor.request("textDocument/formatting", Some(formatting));
    assert_eq!(unopened["error"]["code"], -32602);

    editor.send_frame(br#"{"jsonrpc":"2.0","method": "#);
    let parse_error = editor.read();
    assert_eq!(parse_error["jsonrpc"], "2.0");
    assert_eq!(parse_error.get("id"), Some(&Value::Null));
    assert_eq!(parse_error["error"]["code"], -32700);
    let unknown_after = editor.request("unknownAfterMalformed", None);
    assert_eq!(unknown_after["error"]["code"], -32601);
    editor.shutdown();
}

#[trace("FR-032-AC-2", "FR-032-AC-3", "FR-032-AC-6", "FR-032-AC-10")]
#[test]
fn incremental_edits_use_the_selected_unicode_encoding() {
    let edited = SOURCE.replacen("= label()", "= missing()", 1);
    let call_start = edited
        .find("missing")
        .expect("fixture has an unresolved call");
    let line_start = edited[..call_start].rfind('\n').expect("fixture has lines") + 1;
    let preceding = &edited[line_start..call_start];

    for (advertised, expected, character) in [
        (None, "utf-16", preceding.encode_utf16().count()),
        (Some("utf-8"), "utf-8", preceding.len()),
        (Some("utf-32"), "utf-32", preceding.chars().count()),
    ] {
        let mut editor = Editor::start();
        let options = advertised.map_or_else(
            || json!({}),
            |encoding| json!({ "general": { "positionEncodings": [encoding] } }),
        );
        let capabilities = editor.initialize(options);
        assert_eq!(capabilities["positionEncoding"], expected);
        editor.open(URI, 1, &edited);
        assert!(!editor.diagnostics(URI, 1).as_array().unwrap().is_empty());
        editor.notify(
            "textDocument/didChange",
            Some(json!({
                "textDocument": { "uri": URI, "version": 2 },
                "contentChanges": [{
                    "range": {
                        "start": { "line": 4, "character": character },
                        "end": { "line": 4, "character": character + "missing".len() },
                    },
                    "text": "label",
                }],
            })),
        );
        assert_eq!(editor.diagnostics(URI, 2), json!([]));

        editor.notify(
            "textDocument/didChange",
            Some(json!({
                "textDocument": { "uri": URI, "version": 1 },
                "contentChanges": [{ "text": edited }],
            })),
        );
        editor.notify(
            "textDocument/didSave",
            Some(json!({ "textDocument": { "uri": URI } })),
        );
        assert_eq!(editor.diagnostics(URI, 2), json!([]));
        editor.notify(
            "textDocument/didClose",
            Some(json!({ "textDocument": { "uri": URI } })),
        );
        let close = editor.find("close clears published diagnostics", |packet| {
            packet["method"] == "textDocument/publishDiagnostics" && packet["params"]["uri"] == URI
        });
        assert_eq!(close["params"]["diagnostics"], json!([]));
        editor.shutdown();
    }
}

#[trace("FR-032-AC-2", "FR-032-AC-6", "FR-032-AC-9", "FR-032-AC-10")]
#[test]
fn split_surrogate_rolls_back_the_change_and_reopen_can_reuse_the_version() {
    let text = SOURCE.replace('\n', "\r\n");
    let mut editor = Editor::start();
    editor.initialize(json!({}));
    editor.open(URI, 1, &text);
    assert_eq!(editor.diagnostics(URI, 1), json!([]));

    let use_start = text.find("sample =").expect("call expression in fixture");
    let split = text.rfind('😀').expect("astral character on the call line");
    editor.notify(
        "textDocument/didChange",
        Some(json!({
            "textDocument": { "uri": URI, "version": 2 },
            "contentChanges": [
                {
                    "range": {
                        "start": utf16_position(&text, use_start),
                        "end": utf16_position(&text, use_start + "sample".len()),
                    },
                    "text": "missing",
                },
                {
                    "range": {
                        "start": { "line": 4, "character": utf16_position(&text, split)["character"].as_u64().unwrap() + 1 },
                        "end": utf16_position(&text, split + '😀'.len_utf8()),
                    },
                    "text": "",
                },
            ],
        })),
    );
    let log = editor.find("invalid notification log", |packet| {
        packet["method"] == "window/logMessage"
    });
    assert!(
        log.get("id").is_none(),
        "notification took an RPC response: {log}"
    );
    editor.notify(
        "textDocument/didSave",
        Some(json!({ "textDocument": { "uri": URI } })),
    );
    assert_eq!(editor.diagnostics(URI, 1), json!([]));

    editor.notify(
        "textDocument/didClose",
        Some(json!({ "textDocument": { "uri": URI } })),
    );
    let closed = editor.find("close clears published diagnostics", |packet| {
        packet["method"] == "textDocument/publishDiagnostics" && packet["params"]["uri"] == URI
    });
    assert_eq!(closed["params"]["diagnostics"], json!([]));
    let reopened = text.replacen("= label()", "= missing()", 1);
    editor.open(URI, 1, &reopened);
    assert!(!editor.diagnostics(URI, 1).as_array().unwrap().is_empty());
    editor.shutdown();
}

#[trace(
    "FR-032-AC-1",
    "FR-032-AC-2",
    "FR-032-AC-3",
    "FR-032-AC-4",
    "FR-032-AC-5",
    "FR-032-AC-6"
)]
#[test]
fn editor_session_uses_the_same_fsl_answers_as_the_cli() {
    let directory = tempfile::tempdir().expect("live session directory");
    let path = directory.path().join("authoring session.fsl");
    let uri = url::Url::from_file_path(&path).expect("file fixture URI");
    let uri = uri.as_str();

    let syntax_error = SOURCE
        .trim_end()
        .strip_suffix('}')
        .expect("fixture closing brace");
    let semantic_error = SOURCE.replacen("= label()", "= missing()", 1);
    let syntax_cli = cli_check(&path, syntax_error);
    let semantic_cli = cli_check(&path, &semantic_error);
    assert!(!syntax_cli.as_array().unwrap().is_empty());
    assert!(!semantic_cli.as_array().unwrap().is_empty());
    assert_eq!(cli_check(&path, SOURCE), json!([]));
    let formatted = cli()
        .args(["format", "filament", "authoring"])
        .arg(&path)
        .output()
        .expect("fsl format runs");
    assert!(formatted.status.success(), "{:?}", formatted.stderr);
    let formatted = String::from_utf8(formatted.stdout).expect("formatter returns UTF-8");
    assert_ne!(
        formatted, SOURCE,
        "formatting oracle must change the fixture"
    );
    fs::write(&path, "unrelated content on disk\n").expect("stage an unrelated disk snapshot");

    let mut editor = Editor::start();
    let capabilities = editor.initialize(json!({}));
    assert_eq!(capabilities["definitionProvider"], true);
    assert_eq!(capabilities["referencesProvider"], true);
    assert!(capabilities["completionProvider"].is_object());
    editor.open(uri, 1, syntax_error);
    assert_eq!(
        diagnostic_fields(&editor.diagnostics(uri, 1)),
        expected_diagnostics(syntax_error, &syntax_cli)
    );
    change_text(&mut editor, uri, 2, &semantic_error);
    assert_eq!(
        diagnostic_fields(&editor.diagnostics(uri, 2)),
        expected_diagnostics(&semantic_error, &semantic_cli)
    );
    change_text(&mut editor, uri, 3, SOURCE);
    assert_eq!(editor.diagnostics(uri, 3), json!([]));

    let format_params = json!({ "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": true } });
    let edits = request_result(
        &mut editor,
        "textDocument/formatting",
        format_params.clone(),
    );
    assert_eq!(
        edits,
        json!([{
            "range": { "start": utf16_position(SOURCE, 0), "end": utf16_position(SOURCE, SOURCE.len()) },
            "newText": formatted,
        }])
    );

    let declaration = SOURCE.find("label using").expect("fixture declaration");
    let first_use = SOURCE.find("label()").expect("fixture first use");
    let second_use = SOURCE.rfind("label()").expect("fixture second use");
    let location = |byte| {
        json!({
            "uri": uri,
            "range": { "start": utf16_position(SOURCE, byte), "end": utf16_position(SOURCE, byte + "label".len()) },
        })
    };
    let position = utf16_position(SOURCE, first_use + 1);
    let definition = request_result(
        &mut editor,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": position }),
    );
    assert_eq!(
        definition,
        location(declaration),
        "format request must leave the source unchanged"
    );
    for include in [false, true] {
        let references = request_result(
            &mut editor,
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri }, "position": position, "context": { "includeDeclaration": include },
            }),
        );
        let references = references.as_array().expect("references are locations");
        assert_eq!(references.len(), 2 + usize::from(include));
        assert!(references.contains(&location(first_use)));
        assert!(references.contains(&location(second_use)));
        assert_eq!(references.contains(&location(declaration)), include);
    }

    let completion = SOURCE.find("sample =").expect("fixture local name");
    let completion = request_result(
        &mut editor,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": uri }, "position": utf16_position(SOURCE, completion + 1),
        }),
    );
    let items = completion
        .as_array()
        .or_else(|| completion["items"].as_array())
        .expect("completion candidates");
    assert!(
        items.iter().any(|item| item["label"] == "sample"),
        "{completion}"
    );

    change_text(&mut editor, uri, 4, &formatted);
    assert_eq!(editor.diagnostics(uri, 4), json!([]));
    assert_eq!(
        request_result(&mut editor, "textDocument/formatting", format_params),
        json!([])
    );
    editor.notify(
        "textDocument/didSave",
        Some(json!({ "textDocument": { "uri": uri } })),
    );
    assert_eq!(editor.diagnostics(uri, 4), json!([]));
    assert_eq!(
        fs::read_to_string(path).expect("read disk snapshot"),
        "unrelated content on disk\n"
    );
    editor.notify(
        "textDocument/didClose",
        Some(json!({ "textDocument": { "uri": uri } })),
    );
    editor.shutdown();
}
