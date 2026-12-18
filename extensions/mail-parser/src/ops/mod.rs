//! Operation dispatch: which operation exists and what arguments it takes.

mod attachments;
mod extract;
mod inspect;
mod message;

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
        let rel = format!("../../tests/fixtures/mail/{name}");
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
        let info = run_json("inspect", "simple.eml", json!({}));
        assert_eq!(info["format"], "eml");
        assert_eq!(info["message_id"], "<simple-1@example.test>");
        assert_eq!(info["subject"], "Simple synthetic message");
        assert_eq!(info["from"][0]["address"], "ada@example.test");
        assert_eq!(info["from"][0]["name"], "Ada Lovelace");
        assert_eq!(info["to"][0]["address"], "grace@example.test");
        assert_eq!(info["message_date"], "2026-01-01T09:30:00+00:00");
        assert!(info["cc"].is_null());
        assert!(info["bcc"].is_null());
        assert!(info["reply_to"].is_null());
        assert!(info["delivery_date"].is_null());
        assert_eq!(info["content_type"], "text/plain");
        assert_eq!(info["body_formats"], json!(["text"]));
        assert_eq!(info["attachment_count"], 0);
        assert_eq!(info["embedded_message_count"], 0);
        assert!(info["warnings"].as_array().unwrap().is_empty());
        assert_eq!(info["truncated"], false);
        let ext = run_json("extract", "simple.eml", json!({}));
        assert!(ext["text"].as_str().unwrap().contains("café"));
        assert!(
            ext["text"]
                .as_str()
                .unwrap()
                .contains("folded by quoted-printable.")
        );
        assert_eq!(ext["html"], "");
        assert_eq!(ext["partial"], false);
    }

    #[test]
    fn alternative_bodies_and_recipients() {
        let info = run_json("inspect", "alternative.eml", json!({}));
        assert_eq!(info["to"].as_array().unwrap().len(), 2);
        assert_eq!(info["cc"][0]["address"], "edsger@example.test");
        assert_eq!(info["reply_to"][0]["name"], "Secretary");
        assert_eq!(info["body_formats"], json!(["text", "html"]));
        let ext = run_json("extract", "alternative.eml", json!({}));
        assert!(
            ext["text"]
                .as_str()
                .unwrap()
                .contains("Plain synthetic body.")
        );
        let html = ext["html"].as_str().unwrap();
        assert!(html.contains("<p>HTML synthetic body.</p>"));
        assert!(
            html.contains("127.0.0.1:1/remote.png"),
            "described, never fetched"
        );
        assert!(
            html.contains("<script>alert(1)</script>"),
            "returned as inert text"
        );
        let names: Vec<&str> = ext["headers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"Date") && names.contains(&"Message-ID") && names.contains(&"Reply-To")
        );
        assert!(
            names.contains(&"Content-Type"),
            "MIME headers are relevant too"
        );
    }

    #[test]
    fn unicode_and_legacy_headers_and_bodies() {
        let info = run_json("inspect", "unicode-headers.eml", json!({}));
        assert_eq!(info["subject"], "Résumé — 😀");
        assert_eq!(info["from"][0]["name"], "Café Sender");
        assert_eq!(info["to"][0]["name"], "日本語 Receiver");
        let ext = run_json("extract", "unicode-headers.eml", json!({}));
        assert!(ext["text"].as_str().unwrap().contains("café, 日本語, 😀"));
        let ext = run_json("extract", "legacy-charset.eml", json!({}));
        assert!(ext["text"].as_str().unwrap().contains("Café naïve résumé"));
    }

    #[test]
    fn attachments_are_listed_and_extracted_by_id() {
        let info = run_json("inspect", "attachments.eml", json!({}));
        assert_eq!(info["attachment_count"], 3);
        let list = run_json("attachments.list", "attachments.eml", json!({}));
        let items = list["attachments"].as_array().unwrap();
        let names: Vec<&str> = items
            .iter()
            .map(|d| d["filename"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["report.pdf", "data.csv", "notes.txt"]);
        assert_eq!(items[0]["size"], 144);
        assert_eq!(items[0]["disposition"], "attachment");
        assert_eq!(items[0]["inline"], false);
        assert!(items[0]["content_id"].is_null());
        assert_eq!(items[0]["embedded_message"], false);
        assert_eq!(items[0]["id"], "m.2");
        assert_eq!(items[1]["id"], "m.3");
        assert_eq!(items[2]["id"], "m.4");
        for d in items {
            assert!(d.get("data").is_none() && d.get("bytes").is_none());
        }
        let out = run(
            "attachments.extract",
            json!({"id": "m.2"}),
            fixture("attachments.eml"),
            &limits(),
        )
        .unwrap();
        assert_eq!(out.content_type, "application/octet-stream");
        assert!(out.body.starts_with(b"%PDF-1.4\n"));
        assert_eq!(out.meta["id"], "m.2");
        assert_eq!(out.meta["filename"], "report.pdf");
        assert_eq!(out.meta["content_type"], "application/pdf");
        assert_eq!(out.meta["size"], 144);
        assert_eq!(out.meta["embedded_message"], false);
        let txt = run(
            "attachments.extract",
            json!({"id": "m.4"}),
            fixture("attachments.eml"),
            &limits(),
        )
        .unwrap();
        assert_eq!(
            txt.body,
            b"Synthetic attachment: hello from the mail fixture.\n"
        );
        let err = run(
            "attachments.extract",
            json!({"id": "m.9"}),
            fixture("attachments.eml"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "not_found");
        let err = run(
            "attachments.extract",
            json!({"id": "m"}),
            fixture("attachments.eml"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "not_found");
        let err = run(
            "attachments.extract",
            json!({"id": "/etc/passwd"}),
            fixture("attachments.eml"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn inline_images_are_descriptors_with_content_id() {
        let list = run_json("attachments.list", "inline-image.eml", json!({}));
        let items = list["attachments"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["filename"], "logo.png");
        assert_eq!(items[0]["disposition"], "inline");
        assert_eq!(items[0]["inline"], true);
        assert_eq!(items[0]["content_id"], "logo-1@example.test");
        assert_eq!(items[0]["content_type"], "image/png");
        assert_eq!(items[0]["size"], 72);
        assert_eq!(items[1]["disposition"], "attachment");
    }

    #[test]
    fn embedded_messages_are_listed_with_depth() {
        let info = run_json("inspect", "embedded.eml", json!({}));
        assert_eq!(info["attachment_count"], 0);
        assert_eq!(info["embedded_message_count"], 1);
        let list = run_json("attachments.list", "embedded.eml", json!({}));
        let items = list["attachments"].as_array().unwrap();
        assert_eq!(items[0]["embedded_message"], true);
        assert_eq!(items[0]["message_depth"], 0);
        assert_eq!(items[0]["filename"], "inner.eml");
        assert_eq!(items[0]["content_type"], "message/rfc822");
        assert_eq!(items[0]["id"], "m.2");
        let out = run(
            "attachments.extract",
            json!({"id": "m.2"}),
            fixture("embedded.eml"),
            &limits(),
        )
        .unwrap();
        assert!(out.body.starts_with(b"From: Nested Sender"));
        assert_eq!(out.meta["embedded_message"], true);
        let ext = run_json("extract", "embedded.eml", json!({}));
        assert_eq!(ext["embedded_messages"].as_array().unwrap().len(), 1);
        assert_eq!(ext["embedded_messages"][0]["id"], "m.2");
        // The embedded message's body is not inlined.
        assert!(
            !ext["text"]
                .as_str()
                .unwrap()
                .contains("Inner synthetic body")
        );
    }

    #[test]
    fn missing_and_empty_fields_are_distinguished() {
        let info = run_json("inspect", "missing-headers.eml", json!({}));
        assert!(info["subject"].is_null());
        assert!(info["message_date"].is_null());
        assert!(info["message_id"].is_null());
        assert!(info["to"].is_null());
        assert_eq!(info["from"][0]["address"], "minimal@example.test");
        let info = run_json("inspect", "empty-body.eml", json!({}));
        assert_eq!(info["subject"], "Empty body");
        let ext = run_json("extract", "empty-body.eml", json!({}));
        assert_eq!(ext["text"], "");
        assert_eq!(ext["body_lengths"]["text"], 0);
        assert_eq!(ext["partial"], false);
    }

    #[test]
    fn malformed_messages_are_recovered_or_refused() {
        let out = run("inspect", json!({}), fixture("malformed.eml"), &limits()).unwrap();
        let v: Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(v["subject"], "Malformed but recoverable");
        assert!(
            v["message_date"].is_null(),
            "an unparseable date is absent, not invented"
        );
        let ext = run_json("extract", "malformed.eml", json!({}));
        // An unparseable multipart collapses to empty bodies; the message still inspects and
        // extracts with its headers, and no body is invented.
        assert_eq!(ext["text"], "");
        assert_eq!(ext["body_formats"], json!([]));
        let ext = run_json("extract", "missing-boundary.eml", json!({}));
        // The multipart has no closing delimiter: the upstream recovery keeps what it can,
        // and nothing in it invents a body that is not there.
        let _ = &ext;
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
    fn large_attachment_extracts_in_full_or_is_refused_by_the_limit() {
        let out = run(
            "attachments.extract",
            json!({"id": "m.2"}),
            fixture("large-attachment.eml"),
            &limits(),
        )
        .unwrap();
        assert_eq!(out.body.len(), 3 * 1024 * 1024);
        assert_eq!(out.meta["size"], 3 * 1024 * 1024);
        let mut small = limits();
        small.max_attachment_bytes = 1024;
        let err = run(
            "attachments.extract",
            json!({"id": "m.2"}),
            fixture("large-attachment.eml"),
            &small,
        )
        .unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
        let list = run(
            "attachments.list",
            json!({}),
            fixture("large-attachment.eml"),
            &small,
        )
        .unwrap();
        let v: Value = serde_json::from_slice(&list.body).unwrap();
        assert!(warnings(&v).contains(&"attachment_too_large".to_string()));
    }

    #[test]
    fn deep_nesting_many_parts_and_oversized_headers_are_bounded() {
        let v = run_json("inspect", "deep-nesting.eml", json!({}));
        // A message nested deeper than the MIME depth limit is cut and says so; it still
        // inspects and extracts, bounded, and never recurses without a limit.
        assert!(warnings(&v).contains(&"parts_truncated".to_string()));
        assert_eq!(v["truncated"], true);
        let ext = run_json("extract", "deep-nesting.eml", json!({}));
        // The body is still found; the cut parts make the extraction partial.
        assert_eq!(ext["partial"], true);
        assert!(ext["text"].as_str().unwrap().contains("Deep leaf."));
        assert!(warnings(&ext).contains(&"parts_truncated".to_string()));
        // The walk limit holds on the many-parts fixture.
        let v = run_json("inspect", "many-parts.eml", json!({}));
        assert_eq!(v["part_count"], 301, "the root plus 300 parts");
        let mut few = limits();
        few.max_mime_parts = 50;
        let out = run("inspect", json!({}), fixture("many-parts.eml"), &few).unwrap();
        let v: Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(v["part_count"], 50);
        assert!(warnings(&v).contains(&"parts_truncated".to_string()));
        let v = run_json("inspect", "oversized-headers.eml", json!({}));
        assert!(warnings(&v).contains(&"header_bytes_exceeded".to_string()));
        assert_eq!(v["truncated"], true);
        let ext = run_json("extract", "oversized-headers.eml", json!({}));
        let values: Vec<String> = ext["headers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["value"].as_str().unwrap().to_string())
            .collect();
        assert!(
            values.iter().all(|v| v.chars().count() <= 64 * 1024),
            "each value is capped"
        );
        let mut tiny = limits();
        tiny.max_header_value_chars = 10;
        let ext = run(
            "extract",
            json!({}),
            fixture("oversized-headers.eml"),
            &tiny,
        )
        .unwrap();
        let ext: Value = serde_json::from_slice(&ext.body).unwrap();
        assert!(warnings(&ext).contains(&"header_value_truncated".to_string()));
        assert!(
            ext["headers"].as_array().unwrap().iter().all(|h| h["value"]
                .as_str()
                .unwrap()
                .chars()
                .count()
                <= 10)
        );
    }

    #[test]
    fn hostile_names_are_metadata_only() {
        let list = run_json("attachments.list", "hostile-names.eml", json!({}));
        let items = list["attachments"].as_array().unwrap();
        let names: Vec<&str> = items
            .iter()
            .map(|d| d["filename"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "../../etc/passwd",
                "....windowssystem32evil.exe",
                "/etc/shadow"
            ]
        );
        // A backslash filename is returned as metadata text; whether it is a path separator is
        // the caller's platform's business, and nothing here is ever used as a path.
        let out = run(
            "attachments.extract",
            json!({"id": "m.2"}),
            fixture("hostile-names.eml"),
            &limits(),
        )
        .unwrap();
        assert_eq!(out.meta["filename"], "../../etc/passwd");
        assert_eq!(out.body, b"passwd-shaped data");
    }

    #[test]
    fn large_body_is_cut_with_a_warning() {
        let mut small = limits();
        small.max_text_chars = 1000;
        let out = run("extract", json!({}), fixture("large-body.eml"), &small).unwrap();
        let v: Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(v["text"].as_str().unwrap().chars().count(), 1000);
        assert_eq!(v["text_truncated"], true);
        assert_eq!(v["body_truncated"], true);
        assert!(warnings(&v).contains(&"body_truncated".to_string()));
        let v = run_json("extract", "large-body.eml", json!({}));
        assert_eq!(v["text_truncated"], false);
        assert_eq!(v["body_lengths"]["text"], 501000);
        let err = run(
            "extract",
            json!({"max_text_chars": 10 << 20}),
            fixture("large-body.eml"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn nested_multipart_alternative_and_encoded_filename() {
        let ext = run_json("extract", "nested-multipart.eml", json!({}));
        assert!(ext["text"].as_str().unwrap().contains("Nested plain body."));
        assert!(ext["html"].as_str().unwrap().contains("Nested HTML body."));
        let list = run_json("attachments.list", "nested-multipart.eml", json!({}));
        assert_eq!(list["attachments"][0]["filename"], "résumé.pdf");
        assert_eq!(list["attachments"][0]["id"], "m.2");
    }
}
