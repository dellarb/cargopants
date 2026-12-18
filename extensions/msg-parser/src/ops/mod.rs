//! Operation dispatch: which operation exists and what arguments it takes.

mod attachments;
mod extract;
mod inspect;
pub mod message;

use crate::{Fail, Limits, Output};
use serde_json::{Value, json};

pub const OPERATIONS: &[&str] = &[
    "inspect",
    "extract",
    "attachments.list",
    "attachments.extract",
];

pub fn run(op: &str, options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    if !OPERATIONS.contains(&op) {
        return Err(Fail::new(
            "unsupported_operation",
            "the operation is not supported",
        ));
    }
    let options = if options.is_null() {
        json!({})
    } else {
        options
    };
    if !options.is_object() {
        return Err(Fail::options("options must be a JSON object"));
    }
    match op {
        "inspect" => inspect::inspect(options, data, limits),
        "extract" => extract::extract(options, data, limits),
        "attachments.list" => attachments::list(options, data, limits),
        "attachments.extract" => attachments::extract(options, data, limits),
        _ => Err(Fail::new(
            "unsupported_operation",
            "the operation is not supported",
        )),
    }
}

#[cfg(test)]
mod fixture_tests {
    use super::*;
    use crate::tests::limits;
    use serde_json::Value;

    /// Fixture path: the repo's tests/fixtures tree as seen from the crate directory
    /// (`extensions/<id>`), which is where cargo runs the unit tests (host or the pinned
    /// container, where the repo is mounted at /work).
    fn fixture(name: &str) -> Vec<u8> {
        let rel = format!("../../tests/fixtures/msg/{name}");
        std::fs::read(&rel)
            .or_else(|_| std::fs::read(format!("/work/{rel}")))
            .unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn run_json(op: &str, name: &str, options: Value) -> Value {
        let out = run(op, options, fixture(name), &limits()).unwrap();
        serde_json::from_slice(&out.body).unwrap()
    }

    fn warnings(v: &Value) -> Vec<String> {
        v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["code"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn simple_message_inspect_and_extract() {
        let info = run_json("inspect", "simple.msg", json!({}));
        assert_eq!(info["format"], "msg");
        assert_eq!(info["subject"], "Simple synthetic MSG");
        assert_eq!(info["message_id"], "<simple-msg@example.test>");
        assert_eq!(info["from"][0]["name"], "Ada Lovelace");
        assert_eq!(info["from"][0]["address"], "ada@example.test");
        assert_eq!(info["to"][0]["address"], "grace@example.test");
        assert!(info["cc"].is_null());
        assert!(info["bcc"].is_null());
        assert!(info["delivery_date"].is_string());
        assert_eq!(info["body_formats"], json!(["text"]));
        assert_eq!(info["attachment_count"], 0);
        let ext = run_json("extract", "simple.msg", json!({}));
        assert!(
            ext["text"]
                .as_str()
                .unwrap()
                .contains("Hello from a synthetic MSG message.")
        );
        assert_eq!(ext["html"], "");
        let names: Vec<&str> = ext["headers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"Message-ID") && names.contains(&"Date") && names.contains(&"From")
        );
    }

    #[test]
    fn recipients_are_kept_by_kind() {
        let info = run_json("inspect", "recipients.msg", json!({}));
        assert_eq!(info["to"].as_array().unwrap().len(), 2);
        assert_eq!(info["cc"][0]["address"], "edsger@example.test");
        assert_eq!(info["bcc"][0]["address"], "barbara@example.test");
    }

    #[test]
    fn unicode_fields() {
        let info = run_json("inspect", "unicode.msg", json!({}));
        assert_eq!(info["subject"], "Résumé — 😀 unicode");
        assert_eq!(info["from"][0]["name"], "Café Sender");
        assert_eq!(info["to"][0]["name"], "日本語 Receiver");
        let ext = run_json("extract", "unicode.msg", json!({}));
        assert!(ext["text"].as_str().unwrap().contains("café, 日本語, 😀"));
    }

    #[test]
    fn html_body_is_untrusted_text() {
        let ext = run_json("extract", "html-body.msg", json!({}));
        let html = ext["html"].as_str().unwrap();
        assert!(html.contains("<p>HTML synthetic body.</p>"));
        assert!(html.contains("127.0.0.1:1/remote.png"));
        assert!(html.contains("<script>alert(1)</script>"));
        assert_eq!(ext["body_formats"], json!(["text", "html"]));
        assert_eq!(ext["text"], "Plain alternative.");
    }

    #[test]
    fn compressed_rtf_yields_html() {
        let ext = run_json("extract", "rtf-body.msg", json!({}));
        let html = ext["html"].as_str().unwrap();
        assert!(html.contains("RTF synthetic HTML body."), "{html}");
        assert_eq!(ext["body_formats"], json!(["html"]));
        let plain = run_json("extract", "plain-rtf-body.msg", json!({}));
        assert_eq!(plain["html"], "");
        assert_eq!(plain["text"], "");
        assert_eq!(plain["body_formats"], json!([]));
    }

    #[test]
    fn attachments_are_listed_and_extracted_by_id() {
        let info = run_json("inspect", "attachments.msg", json!({}));
        assert_eq!(info["attachment_count"], 3);
        let list = run_json("attachments.list", "attachments.msg", json!({}));
        let items = list["attachments"].as_array().unwrap();
        let names: Vec<&str> = items
            .iter()
            .map(|d| d["filename"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["report.pdf", "notes.txt", "logo.png"]);
        assert_eq!(items[0]["id"], "a.0");
        assert_eq!(items[0]["content_type"], "application/pdf");
        assert_eq!(items[0]["size"], 144);
        assert_eq!(items[0]["disposition"], "attachment");
        assert_eq!(items[0]["inline"], false);
        assert_eq!(items[2]["disposition"], "inline");
        assert_eq!(items[2]["inline"], true);
        assert_eq!(items[2]["content_id"], "logo-1@example.test");
        let out = run(
            "attachments.extract",
            json!({"id": "a.0"}),
            fixture("attachments.msg"),
            &limits(),
        )
        .unwrap();
        assert_eq!(out.content_type, "application/octet-stream");
        assert!(out.body.starts_with(b"%PDF-1.4\n"));
        assert_eq!(out.meta["id"], "a.0");
        assert_eq!(out.meta["filename"], "report.pdf");
        assert_eq!(out.meta["size"], 144);
        let txt = run(
            "attachments.extract",
            json!({"id": "a.1"}),
            fixture("attachments.msg"),
            &limits(),
        )
        .unwrap();
        assert_eq!(
            txt.body,
            b"Synthetic attachment: hello from the msg fixture.\n"
        );
        let err = run(
            "attachments.extract",
            json!({"id": "a.9"}),
            fixture("attachments.msg"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "not_found");
        let err = run(
            "attachments.extract",
            json!({"id": "/etc/passwd"}),
            fixture("attachments.msg"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn embedded_messages_are_listed_and_their_own_attachments_reachable() {
        let list = run_json("attachments.list", "embedded.msg", json!({}));
        let items = list["attachments"].as_array().unwrap();
        let ids: Vec<&str> = items.iter().map(|d| d["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a.0", "a.0.0", "a.1"]);
        assert_eq!(items[0]["embedded_message"], true);
        assert_eq!(items[0]["message_depth"], 0);
        assert_eq!(items[1]["embedded_message"], false);
        assert_eq!(items[1]["message_depth"], 1);
        assert_eq!(items[1]["filename"], "inner.txt");
        let nested = run(
            "attachments.extract",
            json!({"id": "a.0"}),
            fixture("embedded.msg"),
            &limits(),
        )
        .unwrap();
        assert!(nested.body.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]));
        assert_eq!(nested.meta["embedded_message"], true);
        let inner = run(
            "attachments.extract",
            json!({"id": "a.0.0"}),
            fixture("embedded.msg"),
            &limits(),
        )
        .unwrap();
        assert_eq!(
            inner.body,
            b"Synthetic attachment: hello from the msg fixture.\n"
        );
        assert_eq!(inner.meta["message_depth"], 1);
        let ext = run_json("extract", "embedded.msg", json!({}));
        assert_eq!(ext["embedded_messages"].as_array().unwrap().len(), 1);
        assert_eq!(ext["embedded_messages"][0]["id"], "a.0");
    }

    #[test]
    fn missing_fields_are_null_not_invented() {
        let info = run_json("inspect", "missing-fields.msg", json!({}));
        assert!(info["subject"].is_null());
        assert!(info["from"].is_null());
        assert!(info["to"].is_null());
        assert!(info["message_id"].is_null());
        assert!(info["reply_to"].is_null());
        let ext = run_json("extract", "missing-fields.msg", json!({}));
        assert_eq!(ext["text"], "");
        assert_eq!(ext["partial"], false);
    }

    #[test]
    fn hostile_names_are_metadata_only() {
        let list = run_json("attachments.list", "hostile-names.msg", json!({}));
        let items = list["attachments"].as_array().unwrap();
        let names: Vec<&str> = items
            .iter()
            .map(|d| d["filename"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "../../etc/passwd",
                "/etc/shadow",
                "..\\..\\windows\\system32\\evil.exe"
            ]
        );
        let out = run(
            "attachments.extract",
            json!({"id": "a.0"}),
            fixture("hostile-names.msg"),
            &limits(),
        )
        .unwrap();
        assert_eq!(out.meta["filename"], "../../etc/passwd");
        assert_eq!(out.body, b"passwd-shaped data");
    }

    #[test]
    fn corrupt_and_truncated_files_are_malformed_not_panics() {
        let err = run("inspect", json!({}), fixture("corrupt.msg"), &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
        let err = run("inspect", json!({}), fixture("truncated.msg"), &limits()).unwrap_err();
        assert_eq!(err.code, "malformed_document");
        let err = run(
            "inspect",
            json!({}),
            fixture("not-a-message.txt"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "malformed_document");
    }

    #[test]
    fn large_and_many_attachments_are_bounded() {
        let out = run(
            "attachments.extract",
            json!({"id": "a.0"}),
            fixture("large-attachment.msg"),
            &limits(),
        )
        .unwrap();
        assert_eq!(out.body.len(), 3 * 1024 * 1024);
        let mut small = limits();
        small.max_attachment_bytes = 1024;
        let err = run(
            "attachments.extract",
            json!({"id": "a.0"}),
            fixture("large-attachment.msg"),
            &small,
        )
        .unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
        let mut few = limits();
        few.max_attachments = 5;
        let list = run(
            "attachments.list",
            json!({}),
            fixture("many-attachments.msg"),
            &few,
        )
        .unwrap();
        let v: Value = serde_json::from_slice(&list.body).unwrap();
        assert_eq!(v["attachments"].as_array().unwrap().len(), 5);
        assert!(warnings(&v).contains(&"attachments_truncated".to_string()));
    }

    #[test]
    fn rtf_decompression_is_bounded() {
        // A compressed header claiming a huge expanded size is refused before allocating.
        let mut data = vec![0u8; 32];
        data[0..4].copy_from_slice(&20u32.to_le_bytes());
        data[4..8].copy_from_slice(&(1u32 << 30).to_le_bytes());
        data[8..12].copy_from_slice(&0x75465A4Cu32.to_le_bytes());
        assert!(matches!(
            crate::ops::message::decompress_rtf(&data, 1 << 20),
            crate::ops::message::RtfResult::TooLarge
        ));
    }
}
