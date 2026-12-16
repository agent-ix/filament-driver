// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise transport recovery, lifecycle, snapshots and wire positions in a running server.

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use ix_trace_rs::trace;
use serde_json::{json, Value};
use support::Editor;

const SOURCE: &str = include_str!("fixtures/authoring.fsl");
const URI: &str = "file:///fsl%20editor%20session.fsl";

fn cli() -> Command {
    Command::new(
        Path::new(env!("CARGO_BIN_EXE_fsl-lsp"))
            .with_file_name(format!("fsl{}", std::env::consts::EXE_SUFFIX)),
    )
}

fn cli_check(path: &Path, text: &str) -> Value {
    check_with_libraries(path, text, &[])
}

fn check_with_libraries(path: &Path, text: &str, libraries: &[(&str, &Path)]) -> Value {
    fs::write(path, text).expect("write the exact CLI input");
    let mut command = cli();
    command.arg("check").arg(path);
    for (identity, library) in libraries {
        command
            .arg("--library")
            .arg(format!("{identity}={}", library.display()));
    }
    let outcome = command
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

fn assert_foreign_diagnostics(actual: &Value, foreign_text: &str, foreign_uri: &str, cli: &Value) {
    let expected = expected_diagnostics(foreign_text, cli);
    let actual = actual
        .as_array()
        .expect("root publication is a diagnostic array");
    assert!(!expected.is_empty());
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(actual["code"], expected["code"]);
        assert_eq!(actual["message"], expected["message"]);
        assert_eq!(actual["severity"], expected["severity"]);
        let origin = json!({ "line": 0, "character": 0 });
        assert_eq!(actual["range"], json!({ "start": origin, "end": origin }));
        assert_eq!(actual["data"], cli[index]["locus"]);
        assert_eq!(
            actual["relatedInformation"][0]["location"],
            json!({
                "uri": foreign_uri, "range": expected["range"],
            })
        );
    }
}

#[trace("FR-032-AC-1", "FR-032-AC-9")]
#[test]
fn lifecycle_and_recoverable_errors_preserve_the_stdio_connection() {
    let mut editor = Editor::start();
    let before = editor.request("textDocument/formatting", None);
    assert_eq!(before["id"], 1);
    assert_eq!(before["error"]["code"], -32002);
    let capabilities = editor.initialize(json!({}));
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    assert_eq!(capabilities["textDocumentSync"]["openClose"], true);
    assert_eq!(capabilities["textDocumentSync"]["change"], 2);
    assert_eq!(capabilities["documentFormattingProvider"], true);

    let unknown = editor.request("textDocument/undefinedMethod", Some(json!({})));
    assert_eq!(unknown["id"], 3);
    assert_eq!(unknown["error"]["code"], -32601);
    let bad_params = editor.request("textDocument/formatting", Some(json!({})));
    assert_eq!(bad_params["id"], 4);
    assert_eq!(bad_params["error"]["code"], -32602);

    let uri = json!({ "uri": URI });
    let formatting =
        json!({ "textDocument": uri, "options": { "tabSize": 2, "insertSpaces": true } });
    let unopened = editor.request("textDocument/formatting", Some(formatting));
    assert_eq!(unopened["id"], 5);
    assert_eq!(unopened["error"]["code"], -32602);

    editor.send_frame(br#"{"jsonrpc":"2.0","method": "#);
    let parse_error = editor.read();
    assert_eq!(parse_error["jsonrpc"], "2.0");
    assert_eq!(parse_error.get("id"), Some(&Value::Null));
    assert_eq!(parse_error["error"]["code"], -32700);
    editor.send_frame(
        br#"{"jsonrpc":"2.0","id":200,"method":"textDocument/formatting","params":42}"#,
    );
    let bad_envelope = editor.read();
    assert_eq!(bad_envelope.get("id"), Some(&Value::Null));
    assert_eq!(bad_envelope["error"]["code"], -32600);
    let unknown_after = editor.request("unknownAfterMalformed", None);
    assert_eq!(unknown_after["id"], 6);
    assert_eq!(unknown_after["error"]["code"], -32601);
    editor.shutdown();
}

#[trace("FR-032-AC-1", "FR-032-AC-9")]
#[test]
fn a_trailing_bad_header_does_not_discard_the_preceding_complete_frame() {
    let mut editor = Editor::start();
    editor.initialize(json!({}));
    editor.send_frame_with_trailing_header(
        br#"{"jsonrpc":"2.0","id":"preceding-frame","method":"missingMethod"}"#,
        b"Content-Length: missing\r\n\r\n",
    );
    let preceding = editor.read();
    assert_eq!(preceding["id"], "preceding-frame");
    assert_eq!(preceding["error"]["code"], -32601);
    let terminal = editor.read();
    assert_eq!(terminal.get("id"), Some(&Value::Null));
    assert_eq!(terminal["error"]["code"], -32700);
    editor.expect_exit(false);
}

#[trace("FR-032-AC-2", "FR-032-AC-9")]
#[test]
fn positional_lsp_structures_log_without_reply_or_document_mutation() {
    let mut editor = Editor::start();
    let invalid_initialize = editor.request(
        "initialize",
        Some(json!({ "capabilities": { "general": [null, null, null, ["utf-8"]] } })),
    );
    assert_eq!(invalid_initialize["error"]["code"], -32602);
    editor.initialize(json!({ "general": { "positionEncodings": ["utf-16"] } }));
    editor.open(URI, 1, SOURCE);
    assert_eq!(editor.diagnostics(URI, 1), json!([]));

    for params in [json!([{ "uri": URI }]), json!({ "textDocument": [URI] })] {
        editor.notify("textDocument/didClose", Some(params));
        let log = editor.read();
        assert_eq!(log["method"], "window/logMessage");
        assert_eq!(log["params"]["message"], "Invalid method parameters");
        assert!(log.get("id").is_none());

        let id = editor.send_request(
            "textDocument/formatting",
            Some(json!({
                "textDocument": { "uri": URI }, "options": { "tabSize": 4, "insertSpaces": true }
            })),
        );
        let reply = editor.read();
        assert_eq!(
            reply["id"], id,
            "the next packet is the explicit request reply"
        );
        assert!(
            reply["result"].is_array(),
            "the document is still open: {reply}"
        );
    }

    let bad_request = editor.request(
        "textDocument/definition",
        Some(json!({
            "textDocument": { "uri": URI }, "position": [0, 0]
        })),
    );
    assert_eq!(bad_request["error"]["code"], -32602);
    editor.notify(
        "textDocument/didChange",
        Some(json!({
            "textDocument": { "uri": URI, "version": 2 }, "contentChanges": [{
                "range": { "start": [0, 0], "end": { "line": 0, "character": 0 } }, "text": "!"
            }]
        })),
    );
    let log = editor.read();
    assert_eq!(log["method"], "window/logMessage");
    assert_eq!(log["params"]["message"], "Invalid method parameters");
    assert!(log.get("id").is_none());
    change_text(&mut editor, URI, 2, SOURCE);
    assert_eq!(editor.diagnostics(URI, 2), json!([]));
    editor.shutdown();
}

#[trace("FR-032-AC-1", "FR-032-AC-9")]
#[test]
fn maximum_encoded_id_fits_a_reply_and_larger_ids_are_refused() {
    let mut editor = Editor::start();
    editor.initialize(json!({}));
    let largest = "\0".repeat(4096);
    let request = |id: &str| json!({ "jsonrpc": "2.0", "id": id, "method": "missingMethod" });
    editor.send_frame(&serde_json::to_vec(&request(&largest)).unwrap());
    let reply = editor.read();
    assert_eq!(reply["id"], largest);
    assert_eq!(reply["error"]["code"], -32601);

    editor.send_frame(&serde_json::to_vec(&request(&"\0".repeat(4097))).unwrap());
    let refused = editor.read();
    assert_eq!(refused.get("id"), Some(&Value::Null));
    assert_eq!(refused["error"]["code"], -32600);
    editor.shutdown();
}

#[trace("FR-032-AC-2", "FR-032-AC-6", "FR-032-AC-10")]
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

#[trace("FR-032-AC-2")]
#[test]
fn a_refused_ranged_batch_requires_resynchronization_before_later_relative_edits() {
    let original = format!("{SOURCE}{}", " ".repeat(256 * 1024));
    let edited = original.replacen("= label()", "= missing()", 1);
    let start = edited.find("missing").unwrap();
    let replace = |text: &str, width: usize, replacement: &str| {
        json!({
            "range": { "start": utf16_position(text, start), "end": utf16_position(text, start + width) },
            "text": replacement
        })
    };
    let mut editor = Editor::start();
    editor.initialize(json!({}));
    editor.open(URI, 1, &original);
    assert_eq!(editor.diagnostics(URI, 1), json!([]));

    let mut oversized = vec![replace(&original, "label".len(), "missing")];
    oversized.extend(std::iter::repeat_n(json!({
        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } },
        "text": ""
    }), 32));
    let send = |editor: &mut Editor, version, changes, reason| {
        editor.notify(
            "textDocument/didChange",
            Some(json!({
                "textDocument": { "uri": URI, "version": version }, "contentChanges": changes,
            })),
        );
        let log = editor.read();
        assert_eq!(log["method"], "window/logMessage");
        assert_eq!(log["params"]["message"], reason);
        assert!(log.get("id").is_none());
    };
    send(&mut editor, 2, oversized, "Document changes exceed the language server edit work limit. Retry this version, send full text, or reopen the document");
    let resync = "Document change needs a full-text replacement or reopen to resynchronize";
    send(
        &mut editor,
        3,
        vec![replace(&edited, "missing".len(), "label")],
        resync,
    );
    send(
        &mut editor,
        2,
        vec![replace(&original, "label".len(), "missing")],
        resync,
    );
    editor.notify(
        "textDocument/didSave",
        Some(json!({ "textDocument": { "uri": URI } })),
    );
    assert_eq!(editor.diagnostics(URI, 1), json!([]));

    change_text(&mut editor, URI, 3, &edited);
    assert!(!editor.diagnostics(URI, 3).as_array().unwrap().is_empty());
    editor.notify(
        "textDocument/didChange",
        Some(json!({
            "textDocument": { "uri": URI, "version": 4 },
            "contentChanges": [replace(&edited, "missing".len(), "label")],
        })),
    );
    assert_eq!(editor.diagnostics(URI, 4), json!([]));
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

#[trace("FR-032-AC-2", "FR-032-AC-3", "FR-032-AC-9", "FR-032-AC-10")]
#[test]
fn dependency_overlays_refresh_root_diagnostics_and_keep_publication_ownership() {
    const IDENTITY: &str = "driver/check-library";
    const ROOT: &str = include_str!("../../fsl-cli/tests/fixtures/check-with-library.fsl");
    const LIBRARY: &str = "language \"ix:native\" edition \"1-draft\";\n\
        profile v = \"filament.value.complete/v1\";\n\
        predicate Ready using v (ready: Boolean): Boolean { ready }\n";
    let invalid_library = LIBRARY
        .trim_end()
        .strip_suffix('}')
        .expect("library closing delimiter");
    let directory = tempfile::tempdir().expect("dependency session directory");
    let root = directory.path().join("root.fsl");
    let library = directory.path().join("library.fsl");
    let unrelated = directory.path().join("unrelated.fsl");
    fs::write(&library, invalid_library).expect("stage invalid dependency disk bytes");
    let disk_outcome = check_with_libraries(&root, ROOT, &[(IDENTITY, &library)]);
    let root_uri = url::Url::from_file_path(&root).unwrap();
    let library_uri = url::Url::from_file_path(&library).unwrap();
    let unrelated_uri = url::Url::from_file_path(&unrelated).unwrap();
    let root_uri = root_uri.as_str();
    let library_uri = library_uri.as_str();
    let alternate_library_uri = library_uri.replace("library.fsl", "%6Cibrary.fsl");

    let mut editor = Editor::start();
    editor.initialize_with_options(
        json!({ "textDocument": { "publishDiagnostics": { "relatedInformation": true } } }),
        Some(json!({ (root_uri): { "libraries": { (IDENTITY): library_uri } } })),
    );
    editor.open(root_uri, 1, ROOT);
    let first_publication = editor.read();
    assert_eq!(
        first_publication["method"],
        "textDocument/publishDiagnostics"
    );
    assert_eq!(
        first_publication["params"]["uri"], root_uri,
        "only the checked root owns this result"
    );
    assert_eq!(first_publication["params"]["version"], 1);
    assert_foreign_diagnostics(
        &first_publication["params"]["diagnostics"],
        invalid_library,
        library_uri,
        &disk_outcome,
    );

    editor.open(library_uri, 1, LIBRARY);
    assert_eq!(editor.diagnostics(root_uri, 1), json!([]));
    assert_eq!(editor.diagnostics(library_uri, 1), json!([]));

    editor.open(&alternate_library_uri, 1, invalid_library);
    let alias_error = editor.find("same-path overlay rejection", |packet| {
        packet["method"] == "window/logMessage"
    });
    assert!(alias_error.get("id").is_none());
    editor.open(unrelated_uri.as_str(), 1, invalid_library);
    assert!(!editor
        .diagnostics(unrelated_uri.as_str(), 1)
        .as_array()
        .unwrap()
        .is_empty());
    let position = utf16_position(ROOT, ROOT.find("L::Ready").unwrap() + "L::".len());
    let definition = request_result(
        &mut editor,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": root_uri }, "position": position,
        }),
    );
    assert_eq!(
        definition["uri"], library_uri,
        "only the accepted overlay supplies the library"
    );

    editor.notify(
        "textDocument/didClose",
        Some(json!({ "textDocument": { "uri": library_uri } })),
    );
    let restored = editor.find(
        "root dependency refusal after closing the overlay",
        |packet| {
            packet["method"] == "textDocument/publishDiagnostics"
                && packet["params"]["uri"] == root_uri
                && packet["params"]["diagnostics"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty())
        },
    );
    assert_eq!(
        restored["params"]["version"], 1,
        "dependent change did not edit the root version"
    );
    assert_foreign_diagnostics(
        &restored["params"]["diagnostics"],
        invalid_library,
        library_uri,
        &disk_outcome,
    );
    editor.shutdown();
}

#[trace("FR-032-AC-5", "FR-032-AC-6")]
#[test]
fn qualified_completion_edits_the_full_authored_name() {
    const IDENTITY: &str = "test/overlapping-members";
    const ROOT: &str = "language \"ix:native\" edition \"1-draft\";\n\
        profile p = \"filament.value.complete/v1\";\n\
        import \"test/overlapping-members\" as g;\n\
        union g { both(Boolean, Integer), make(Boolean, Integer) }\n\
        function useUnion using p(x: Boolean): g pure { g::make(x, 1) }\n";
    const LIBRARY: &str = "language \"ix:native\" edition \"1-draft\";\n\
        profile p = \"filament.value.complete/v1\";\n\
        record Payload { ok: Boolean; }\n\
        function both using p(x: Boolean, n: Integer): Boolean pure { x }\n\
        function inspect using p(x: Boolean, n: Integer): Boolean pure { x }\n\
        function ineligible using p(x: Payload, n: Integer): Boolean pure { x.ok }\n";
    let directory = tempfile::tempdir().expect("qualified completion directory");
    let root = directory.path().join("qualified.fsl");
    let library = directory.path().join("library.fsl");
    fs::write(&library, LIBRARY).expect("stage completion dependency");
    let root_uri = url::Url::from_file_path(root).unwrap();
    let library_uri = url::Url::from_file_path(library).unwrap();
    let root_uri = root_uri.as_str();

    let mut editor = Editor::start();
    editor.initialize_with_options(
        json!({}),
        Some(json!({ (root_uri): { "libraries": { (IDENTITY): library_uri.as_str() } } })),
    );
    editor.open(root_uri, 1, ROOT);
    assert_eq!(editor.diagnostics(root_uri, 1), json!([]));
    let start = ROOT
        .find("g::make(")
        .expect("qualified constructor in fixture");
    let end = start + "g::make".len();
    let rows = request_result(
        &mut editor,
        "textDocument/completion",
        json!({
            "textDocument": { "uri": root_uri }, "position": utf16_position(ROOT, start + "g::".len()),
        }),
    );
    let entries = rows
        .as_array()
        .or_else(|| rows["items"].as_array())
        .expect("completion candidates");
    let completion = entries
        .iter()
        .find(|item| item["label"] == "g::inspect")
        .expect("FSL qualified candidate");
    assert_eq!(completion["filterText"], "g::inspect");
    let edit = &completion["textEdit"];
    assert_eq!(
        edit["range"],
        json!({ "start": utf16_position(ROOT, start), "end": utf16_position(ROOT, end) })
    );
    let mut result = ROOT.to_owned();
    result.replace_range(
        start..end,
        edit["newText"].as_str().expect("returned replacement"),
    );
    assert_eq!(result, ROOT.replace("g::make", "g::inspect"));
    editor.shutdown();
}

#[trace("FR-032-AC-8")]
#[test]
fn records_change_to_diagnostics_on_the_largest_driver_fsl_fixture() {
    const FIXTURE: &str = "composition/program.fsl";
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fsl-cli/tests/fixtures");
    let file_uri = |relative: &str| {
        let path = fixtures
            .join(relative)
            .canonicalize()
            .expect("existing FSL fixture");
        url::Url::from_file_path(path)
            .expect("fixture's local URI")
            .to_string()
    };
    let program = fixtures.join(FIXTURE);
    let text = fs::read_to_string(program).expect("largest FSL fixture");
    let uri = file_uri(FIXTURE);
    let mut editor = Editor::start();
    editor.initialize_with_options(
        json!({}),
        Some(json!({ (uri.as_str()): {
        "models": { "test/counter": file_uri("analyze-counter.semantic-ir.json") },
        "libraries": {
            "test/part-a": file_uri("composition/part-a.fsl"),
            "test/part-b": file_uri("composition/part-b.fsl"),
            "test/part-g": file_uri("composition/part-g.fsl"),
        },
    } })),
    );
    editor.open(&uri, 1, &text);
    assert_eq!(
        editor.diagnostics(&uri, 1),
        json!([]),
        "configured fixture is admitted"
    );
    let changed = format!("{text}\n// editor change\n");
    let start = Instant::now();
    change_text(&mut editor, &uri, 2, &changed);
    let diagnostics = editor.diagnostics(&uri, 2);
    let elapsed = start.elapsed();
    assert_eq!(
        diagnostics,
        json!([]),
        "change left the selected program valid"
    );
    println!(
        "change-to-diagnostics: {:.3} ms, fsl-cli/tests/fixtures/{FIXTURE}, {} bytes, {}-{}/debug_assertions={}, configured model test/counter and libraries test/part-a, test/part-b, test/part-g",
        elapsed.as_secs_f64() * 1000.0,
        text.len(),
        std::env::consts::ARCH,
        std::env::consts::OS,
        cfg!(debug_assertions),
    );
    editor.shutdown();
}
