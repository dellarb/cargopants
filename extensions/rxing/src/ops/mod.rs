//! Operation dispatch: which operation exists and what arguments it takes.

mod decode;

use crate::{Fail, Limits, Output};
use serde_json::{Value, json};

pub const OPERATIONS: &[&str] = &["decode"];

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
        "decode" => decode::decode(options, data, limits),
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
        let rel = format!("../../tests/fixtures/rxing/{name}");
        std::fs::read(&rel)
            .or_else(|_| std::fs::read(format!("/work/{rel}")))
            .unwrap_or_else(|e| panic!("{rel}: {e}"))
    }

    fn decode(name: &str, options: Value) -> Value {
        let out = run("decode", options, fixture(name), &limits()).unwrap();
        assert_eq!(out.content_type, "application/json");
        serde_json::from_slice(&out.body).unwrap()
    }

    fn texts(v: &Value) -> Vec<String> {
        v["codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["text"].as_str().unwrap().to_string())
            .collect()
    }

    fn formats(v: &Value) -> Vec<String> {
        v["codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["format"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn single_qr_png_reports_image_dimensions_text_points_and_metadata() {
        let v = decode("qr-url.png", json!({}));
        assert_eq!(v["image"]["width"], 264);
        assert_eq!(v["image"]["height"], 264);
        assert_eq!(v["image"]["format"], "PNG");
        assert_eq!(v["image"]["decoded"], true);
        assert_eq!(formats(&v), ["QR_CODE"]);
        let c = &v["codes"][0];
        assert_eq!(c["text"], "https://example.com/hello");
        assert_eq!(c["encoding"], "latin-1");
        assert_eq!(c["raw"]["base64"], "aHR0cHM6Ly9leGFtcGxlLmNvbS9oZWxsbw==");
        assert_eq!(c["raw"]["bytes"], 25);
        assert_eq!(c["raw"]["bits"], 200);
        assert_eq!(c["orientation"], Value::Null);
        // rxing's QR detector reports the three finder-pattern centres and one alignment point,
        // in that order; x from the left, y from the top, in the image's own pixels.
        assert_eq!(
            c["points"],
            json!([
                {"x": 32.5, "y": 32.5},
                {"x": 232.5, "y": 32.5},
                {"x": 32.5, "y": 232.5},
                {"x": 232.5, "y": 232.5}
            ])
        );
        assert_eq!(
            c["metadata"],
            json!({"error_correction_level": "M", "symbology_identifier": "]Q1"})
        );
        assert!(!c.as_object().unwrap().contains_key("confidence"));
        assert_eq!(v["truncated"], false);
        assert_eq!(v["warnings"], json!([]));
        assert_eq!(v["engine"]["name"], "rxing");
        assert_eq!(v["engine"]["version"], "0.9.4");
    }

    #[test]
    fn every_supported_image_format_decodes_the_same_content() {
        for name in [
            "qr-url.png",
            "qr-url.jpg",
            "qr-url.webp",
            "qr-url.bmp",
            "qr-url.tiff",
        ] {
            let v = decode(name, json!({}));
            assert_eq!(texts(&v), ["https://example.com/hello"], "{name}");
            assert_eq!(v["image"]["width"], 264, "{name}");
            assert_eq!(v["image"]["height"], 264, "{name}");
        }
    }

    #[test]
    fn multiple_qr_codes_are_found_and_ordered_by_detection() {
        let v = decode("multi-qr.png", json!({}));
        let t = texts(&v);
        assert_eq!(t.len(), 2, "{v}");
        assert!(t.contains(&"FIRST-CODE".to_string()));
        assert!(t.contains(&"SECOND-CODE".to_string()));
        for c in v["codes"].as_array().unwrap() {
            let pts = c["points"].as_array().unwrap();
            assert_eq!(pts.len(), 4);
            let xs: Vec<f64> = pts.iter().map(|p| p["x"].as_f64().unwrap()).collect();
            let ys: Vec<f64> = pts.iter().map(|p| p["y"].as_f64().unwrap()).collect();
            assert!(xs.iter().all(|x| x.is_finite()) && ys.iter().all(|y| y.is_finite()));
            // Points belong to the code: the second code sits to the right of the first.
        }
        let first = v["codes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["text"] == "FIRST-CODE")
            .unwrap();
        let second = v["codes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["text"] == "SECOND-CODE")
            .unwrap();
        let minx = |c: &Value| -> f64 {
            c["points"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["x"].as_f64().unwrap())
                .fold(f64::INFINITY, f64::min)
        };
        assert!(minx(first) < minx(second));
    }

    #[test]
    fn single_mode_returns_at_most_one_code() {
        let v = decode("multi-qr.png", json!({"multiple": false}));
        assert_eq!(v["codes"].as_array().unwrap().len(), 1, "{v}");
        let one = v["codes"][0]["text"].to_string();
        assert!(one.contains("FIRST-CODE") || one.contains("SECOND-CODE"));
    }

    #[test]
    fn each_advertised_barcode_format_decodes_its_fixture() {
        let cases: &[(&str, &str, &str)] = &[
            ("qr-url.png", "QR_CODE", "https://example.com/hello"),
            ("code128.png", "CODE_128", "Code128-test"),
            ("code39.png", "CODE_39", "CODE39TEST3"),
            ("code93.png", "CODE_93", "CODE93TEST"),
            ("ean13.png", "EAN_13", "5901234123457"),
            ("ean8.png", "EAN_8", "96385074"),
            ("upca.png", "UPC_A", "042526143205"),
            ("upce.png", "UPC_E", "01234565"),
            ("itf.png", "ITF", "1234567890"),
            ("codabar.png", "CODABAR", "123456"),
            ("aztec.png", "AZTEC", "AZTEC-TEST-123"),
            ("datamatrix.png", "DATA_MATRIX", "DM-TEST-123"),
            ("pdf417.png", "PDF_417", "PDF417 TEST PAYLOAD"),
        ];
        for (name, format, text) in cases {
            let v = decode(name, json!({"try_harder": true}));
            assert_eq!(formats(&v), [*format], "{name}: {v}");
            assert_eq!(v["codes"][0]["text"], *text, "{name}");
            assert!(
                !v["codes"][0]["points"].as_array().unwrap().is_empty(),
                "{name}: rxing reports result points for this format"
            );
        }
    }

    #[test]
    fn mixed_formats_in_one_image_are_all_reported() {
        let v = decode("mixed.png", json!({}));
        let f = formats(&v);
        assert!(f.contains(&"QR_CODE".to_string()), "{v}");
        assert!(f.contains(&"CODE_128".to_string()), "{v}");
        assert!(f.contains(&"EAN_13".to_string()), "{v}");
        assert_eq!(texts(&v).len(), f.len());
    }

    #[test]
    fn unicode_text_round_trips() {
        let v = decode("qr-unicode.jpg", json!({}));
        assert_eq!(texts(&v), ["café 日本語 😀"]);
        assert_eq!(v["codes"][0]["encoding"], "utf-8");
        assert_eq!(v["codes"][0]["raw"]["encoding"], "utf-8");
    }

    #[test]
    fn binary_payload_is_kept_byte_for_byte_with_a_documented_encoding() {
        let v = decode("qr-binary.png", json!({}));
        let c = &v["codes"][0];
        // Bytes 00 01 02 ff fe 68 65 6c 6c 6f were encoded in QR byte mode; rxing's text
        // interpretation is not the payload, the raw bytes are.
        assert_eq!(c["raw"]["base64"], "AAEC//5oZWxsbw==");
        assert_eq!(c["raw"]["bytes"], 10);
        assert_eq!(c["raw"]["bits"], 80);
        assert_eq!(c["raw"]["encoding"], "latin-1");
        assert_eq!(c["encoding"], "latin-1");
        assert_eq!(c["text"], "\u{0}\u{1}\u{2}\u{ff}\u{fe}hello");
    }

    #[test]
    fn inverted_rotated_low_contrast_photographed_and_damaged_images() {
        // An inverted barcode needs rxing's inverted retry (options.inverted); without it the
        // image is a valid picture with no recognisable code.
        let v = decode("inverted.png", json!({}));
        assert_eq!(v["codes"], json!([]));
        let v = decode("inverted.png", json!({"inverted": true}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);
        assert_eq!(v["codes"][0]["inverted"], true);

        let v = decode("rotated.png", json!({}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);
        assert_eq!(v["image"]["width"], 362);

        let v = decode("rotated-90.png", json!({}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);

        // Low contrast (60..200, 2.7:1): rxing's own binarizer handles it.
        let v = decode("low-contrast.png", json!({}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);
        let v = decode("low-contrast.png", json!({"try_harder": true}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);

        // Below the recognisable contrast (140..180): a valid image, no code found.
        let v = decode(
            "unreadable-contrast.png",
            json!({"try_harder": true, "inverted": true}),
        );
        assert_eq!(v["codes"], json!([]));

        let v = decode("photo.jpg", json!({}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);

        let v = decode("damaged.png", json!({}));
        assert_eq!(texts(&v), ["https://example.com/hello"]);
    }

    #[test]
    fn an_image_without_a_barcode_is_a_successful_empty_result() {
        let v = decode("no-barcode.png", json!({}));
        assert_eq!(v["codes"], json!([]));
        assert_eq!(v["truncated"], false);
        assert_eq!(v["image"]["width"], 640);
        assert_eq!(v["image"]["decoded"], true);
    }

    #[test]
    fn format_filters_restrict_what_is_recognised() {
        let v = decode("mixed.png", json!({"formats": ["QR_CODE"]}));
        assert_eq!(formats(&v), ["QR_CODE"]);
        let v = decode("mixed.png", json!({"formats": ["code_128"]}));
        assert_eq!(formats(&v), ["CODE_128"]);
        let v = decode("qr-url.png", json!({"formats": ["EAN_13"]}));
        assert_eq!(v["codes"], json!([]));
        let err = run(
            "decode",
            json!({"formats": ["QR_CODE", "NO_SUCH"]}),
            fixture("qr-url.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = run(
            "decode",
            json!({"formats": []}),
            fixture("qr-url.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = run(
            "decode",
            json!({"formats": ["QR_CODE", "QR_CODE"]}),
            fixture("qr-url.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn result_count_is_bounded_and_truncation_is_reported() {
        let mut lim = limits();
        lim.max_barcodes = 1;
        let out = run("decode", json!({}), fixture("multi-qr.png"), &lim).unwrap();
        let v: Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(v["codes"].as_array().unwrap().len(), 1);
        assert_eq!(v["truncated"], true);
        assert!(
            v["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "results_truncated"),
            "{v}"
        );
        let err = run(
            "decode",
            json!({"max_results": 0}),
            fixture("multi-qr.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = run(
            "decode",
            json!({"max_results": 1000}),
            fixture("multi-qr.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = run(
            "decode",
            json!({"max_results": 200}),
            fixture("multi-qr.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options", "above the registered limit");
    }

    #[test]
    fn payload_and_text_bounds_are_enforced() {
        let mut lim = limits();
        lim.max_payload_bytes = 4;
        let out = run("decode", json!({}), fixture("qr-url.png"), &lim).unwrap();
        let v: Value = serde_json::from_slice(&out.body).unwrap();
        let c = &v["codes"][0];
        assert_eq!(c["text"], Value::Null);
        assert!(c["raw"].is_null());
        assert!(c["text_truncated"].as_bool().unwrap());
        assert!(
            v["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "payload_too_large"),
            "{v}"
        );
        let mut lim = limits();
        lim.max_text_chars = 8;
        let out = run("decode", json!({}), fixture("qr-url.png"), &lim).unwrap();
        let v: Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(v["codes"][0]["text"], "https://");
        assert_eq!(v["codes"][0]["text_truncated"], true);
        assert!(v["codes"][0]["raw"].is_object());
    }

    #[test]
    fn oversized_dimensions_are_refused_before_decoding() {
        let err = run("decode", json!({}), fixture("bomb.png"), &limits()).unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
        let mut lim = limits();
        lim.max_dimension = 100;
        let err = run("decode", json!({}), fixture("qr-url.png"), &lim).unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
        let mut lim = limits();
        lim.max_pixels = 1000;
        let err = run("decode", json!({}), fixture("qr-url.png"), &lim).unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
        let mut lim = limits();
        lim.max_decoded_bytes = 1024;
        let err = run("decode", json!({}), fixture("qr-url.png"), &lim).unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
    }

    #[test]
    fn unsupported_corrupt_and_truncated_images_are_malformed() {
        for name in [
            "not-an-image.txt",
            "unsupported.gif",
            "unsupported.svg",
            "corrupt.png",
            "truncated.png",
        ] {
            let err = run("decode", json!({}), fixture(name), &limits()).unwrap_err();
            assert_eq!(err.code, "malformed_document", "{name}");
        }
        let err = run(
            "decode",
            json!({"formats": ["QR_CODE"]}),
            fixture("corrupt.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "malformed_document");
    }

    #[test]
    fn max_dimension_downscales_and_maps_points_back_to_the_original_image() {
        let full = decode("qr-url.png", json!({}));
        let small = decode("qr-url.png", json!({"max_dimension": 100}));
        assert_eq!(small["image"]["width"], 264);
        assert_eq!(small["image"]["height"], 264);
        assert_eq!(small["image"]["decoded_width"], 100);
        assert_eq!(small["image"]["decoded_height"], 100);
        assert!(
            small["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["code"] == "downscaled"),
            "a downscale is reported: {small}"
        );
        assert_eq!(small["image"]["decoded"], false);
        assert_eq!(texts(&small), ["https://example.com/hello"]);
        // Result points are already in the original image's pixels: downscaling to 100 px
        // moved the finder-pattern centres by at most a few pixels.
        for (a, b) in full["codes"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .zip(small["codes"][0]["points"].as_array().unwrap())
        {
            let ax = a["x"].as_f64().unwrap();
            let bx = b["x"].as_f64().unwrap();
            assert!((ax - bx).abs() < 6.0, "x {ax} vs {bx}");
            assert!(bx <= 264.0, "mapped back into the original image: {bx}");
        }
        let err = run(
            "decode",
            json!({"max_dimension": 10}),
            fixture("qr-url.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
        let err = run(
            "decode",
            json!({"max_dimension": 99999}),
            fixture("qr-url.png"),
            &limits(),
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_options");
    }

    #[test]
    fn options_are_strict() {
        for bad in [
            json!({"try_harder": "yes"}),
            json!({"multiple": 1}),
            json!({"max_results": -1}),
            json!({"max_results": 1.5}),
            json!({"unknown": true}),
        ] {
            let err = run("decode", bad.clone(), fixture("qr-url.png"), &limits()).unwrap_err();
            assert_eq!(err.code, "invalid_options", "{bad}");
        }
    }

    #[test]
    fn a_multi_frame_tiff_does_not_read_past_its_first_frame() {
        let v = decode("multi-frame.tiff", json!({}));
        assert_eq!(texts(&v), ["FRAME-ONE"]);
        assert_eq!(v["image"]["frames"], 1);
    }
}
