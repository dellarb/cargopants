//! `decode`: find and read barcodes in one image.
//!
//! The image is identified from its bytes (never a file name or caller-supplied type), its
//! header dimensions and the memory its decoded buffer would need are checked against the
//! registered limits before any pixel is decoded, and only PNG, JPEG, WebP, BMP and TIFF are
//! decoded. The first frame of a multi-frame file (animated WebP, multi-page TIFF) is read;
//! nothing else is touched.
//!
//! Recognition is rxing's own: `MultiUseMultiFormatReader` for one code and
//! `GenericMultipleBarcodeReader` over it for several, with the caller's `formats` filter and
//! `try_harder` and `inverted` hints. There is no image-processing pipeline of our own and no
//! retry beyond rxing's hints: `inverted` makes rxing run again over the inverted image, which
//! is its own bounded retry. Every barcode is returned exactly as rxing reports it: the text
//! and raw bytes it decoded, its result points (in the decoded image's pixels, mapped back to
//! the original image's coordinates when `max_dimension` downscaled it) and the metadata it
//! attached. Nothing is invented: no confidence, no bounding box, no corners that rxing did
//! not report.

use crate::{Fail, Limits, Output, opts};
use image::ImageReader;
use rxing::common::HybridBinarizer;
use rxing::multi::{GenericMultipleBarcodeReader, MultipleBarcodeReader};
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8Source, MultiFormatReader,
    MultiUseMultiFormatReader, RXingResult, RXingResultMetadataType, RXingResultMetadataValue,
    Reader,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Cursor;

/// The engine's name and pinned version, as the catalogue registers them.
const ENGINE_NAME: &str = "rxing";
const ENGINE_VERSION: &str = env!("RXING_VERSION");

/// The formats the extension advertises, in catalogue order. Every one is validated by the
/// worker crate's own tests against a generated fixture; nothing else is accepted in
/// `options.formats` or reported as a `format`.
pub const FORMATS: &[&str] = &[
    "QR_CODE",
    "DATA_MATRIX",
    "AZTEC",
    "PDF_417",
    "CODE_128",
    "CODE_39",
    "CODE_93",
    "EAN_13",
    "EAN_8",
    "UPC_A",
    "UPC_E",
    "ITF",
    "CODABAR",
];

fn format_name(f: &BarcodeFormat) -> Option<&'static str> {
    Some(match f {
        BarcodeFormat::QR_CODE => "QR_CODE",
        BarcodeFormat::DATA_MATRIX => "DATA_MATRIX",
        BarcodeFormat::AZTEC => "AZTEC",
        BarcodeFormat::PDF_417 => "PDF_417",
        BarcodeFormat::CODE_128 => "CODE_128",
        BarcodeFormat::CODE_39 => "CODE_39",
        BarcodeFormat::CODE_93 => "CODE_93",
        BarcodeFormat::EAN_13 => "EAN_13",
        BarcodeFormat::EAN_8 => "EAN_8",
        BarcodeFormat::UPC_A => "UPC_A",
        BarcodeFormat::UPC_E => "UPC_E",
        BarcodeFormat::ITF => "ITF",
        BarcodeFormat::CODABAR => "CODABAR",
        _ => return None,
    })
}

fn parse_format(name: &str) -> Option<BarcodeFormat> {
    Some(match name.to_ascii_uppercase().as_str() {
        "QR_CODE" => BarcodeFormat::QR_CODE,
        "DATA_MATRIX" => BarcodeFormat::DATA_MATRIX,
        "AZTEC" => BarcodeFormat::AZTEC,
        "PDF_417" => BarcodeFormat::PDF_417,
        "CODE_128" => BarcodeFormat::CODE_128,
        "CODE_39" => BarcodeFormat::CODE_39,
        "CODE_93" => BarcodeFormat::CODE_93,
        "EAN_13" => BarcodeFormat::EAN_13,
        "EAN_8" => BarcodeFormat::EAN_8,
        "UPC_A" => BarcodeFormat::UPC_A,
        "UPC_E" => BarcodeFormat::UPC_E,
        "ITF" => BarcodeFormat::ITF,
        "CODABAR" => BarcodeFormat::CODABAR,
        _ => return None,
    })
}

/// Options of `decode`. Strict: unknown fields and wrong types are refused.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DecodeO {
    /// Barcode formats to look for; all advertised formats when omitted.
    #[serde(default)]
    formats: Option<Vec<String>>,
    /// Find several codes in one image (default true).
    #[serde(default)]
    multiple: Option<bool>,
    /// Spend more effort for accuracy (rxing's try-harder hint; default false).
    #[serde(default)]
    try_harder: Option<bool>,
    /// Also try the inverted image (default false).
    #[serde(default)]
    inverted: Option<bool>,
    /// Most codes returned (1 to the registered limit; default the registered limit).
    #[serde(default)]
    max_results: Option<usize>,
    /// Decode the image downscaled so no side exceeds this many pixels; result points are
    /// mapped back to the original image's coordinates.
    #[serde(default)]
    max_dimension: Option<u32>,
}

const MESSAGES: &[(&str, &str)] = &[
    (
        "payload_too_large",
        "a barcode's payload exceeds the registered payload limit; its text and raw bytes were not returned",
    ),
    (
        "results_truncated",
        "the image holds more barcode results than the limit; the rest were not returned",
    ),
    (
        "unsupported_format",
        "rxing reported a barcode format this extension does not advertise; the result was not returned",
    ),
    (
        "text_truncated",
        "a barcode's decoded text was cut at the registered character limit",
    ),
    (
        "raw_truncated",
        "a barcode's raw payload bytes were cut at the registered byte limit",
    ),
    (
        "metadata_truncated",
        "a barcode's metadata value was cut at the registered byte limit or is of a type this extension does not report",
    ),
    (
        "downscaled",
        "the image was decoded downscaled (options.max_dimension); result points are mapped back to the original image's pixels",
    ),
];

fn warn(warnings: &mut Vec<Value>, code: &str) {
    if warnings.iter().any(|w| w["code"] == code) {
        return;
    }
    let message = MESSAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, m)| *m)
        .unwrap_or("warning");
    warnings.push(json!({"code": code, "message": message}));
}

/// Bounded base64 (RFC 4648 §4, `A-Z a-z 0-9 + /`, `=` padding, no line breaks).
fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// The catalogue's image-format names, mapped from `image`'s. The decoders compiled into this
/// worker are exactly PNG, JPEG, WebP, BMP and TIFF; anything else is not an image it reads.
fn image_format_name(f: image::ImageFormat) -> Option<&'static str> {
    Some(match f {
        image::ImageFormat::Png => "PNG",
        image::ImageFormat::Jpeg => "JPEG",
        image::ImageFormat::WebP => "WEBP",
        image::ImageFormat::Bmp => "BMP",
        image::ImageFormat::Tiff => "TIFF",
        _ => return None,
    })
}

/// Format identification from the bytes (the container's own signature), never the name.
fn identify(data: &[u8]) -> Result<image::ImageFormat, Fail> {
    match image::guess_format(data) {
        Ok(f) if image_format_name(f).is_some() => Ok(f),
        Ok(_) => Err(Fail::malformed(
            "the image format is not one this extension decodes (PNG, JPEG, WebP, BMP or TIFF)",
        )),
        Err(_) => Err(Fail::malformed(
            "the input is not a recognised image (PNG, JPEG, WebP, BMP or TIFF)",
        )),
    }
}

/// Check the header dimensions against the registered limits before any pixel is decoded.
fn check_dimensions(width: u32, height: u32, limits: &Limits) -> Result<u64, Fail> {
    if width == 0 || height == 0 {
        return Err(Fail::malformed("the image has no pixels"));
    }
    if width > limits.max_dimension || height > limits.max_dimension {
        return Err(Fail::limit(
            "the image's dimensions exceed the registered limit",
        ));
    }
    let pixels = (width as u64) * (height as u64);
    if pixels > limits.max_pixels {
        return Err(Fail::limit(
            "the image has more pixels than the registered limit",
        ));
    }
    Ok(pixels)
}

/// The decoded RGBA8 buffer the decoder allocates for an image of `pixels` pixels.
fn decode_bytes(pixels: u64) -> u64 {
    pixels.saturating_mul(4)
}

pub fn decode(options: Value, data: Vec<u8>, limits: &Limits) -> Result<Output, Fail> {
    let o: DecodeO = opts(options)?;
    let possible: Option<HashSet<BarcodeFormat>> = match &o.formats {
        None => None,
        Some(list) => {
            if list.is_empty() {
                return Err(Fail::options(
                    "formats must name at least one supported barcode format",
                ));
            }
            let mut set = HashSet::new();
            for name in list {
                let Some(f) = parse_format(name) else {
                    return Err(Fail::options(format!(
                        "unsupported barcode format: {name} (supported: {})",
                        FORMATS.join(", ")
                    )));
                };
                if !set.insert(f) {
                    return Err(Fail::options("formats names the same format twice"));
                }
            }
            Some(set)
        }
    };
    let multiple = o.multiple.unwrap_or(true);
    let max_results = match o.max_results {
        None => limits.max_barcodes,
        Some(n) if (1..=limits.max_barcodes).contains(&n) => n,
        Some(_) => {
            return Err(Fail::options(format!(
                "max_results must be between 1 and {}",
                limits.max_barcodes
            )));
        }
    };
    let max_dimension = match o.max_dimension {
        None => None,
        Some(n) if (16..=limits.max_working_dimension).contains(&n) => Some(n),
        Some(_) => {
            return Err(Fail::options(format!(
                "max_dimension must be between 16 and {}",
                limits.max_working_dimension
            )));
        }
    };

    let format = identify(&data)?;
    let container = image_format_name(format).expect("identified");
    let (orig_w, orig_h) = ImageReader::with_format(Cursor::new(&data), format)
        .into_dimensions()
        .map_err(|_| Fail::malformed("the image header could not be read"))?;
    let pixels = check_dimensions(orig_w, orig_h, limits)?;
    if decode_bytes(pixels) > limits.max_decoded_bytes {
        return Err(Fail::limit(
            "the decoded image would need more memory than the registered limit",
        ));
    }

    // Decode the first image of the file only: an animated WebP or a multi-page TIFF does not
    // get every frame decoded.
    let decoder = ImageReader::with_format(Cursor::new(&data), format)
        .into_decoder()
        .map_err(|_| Fail::malformed("the image could not be decoded"))?;
    let color = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| Fail::malformed("the image could not be decoded"))?;
    let (width, height) = (color.width(), color.height());
    if (width, height) != (orig_w, orig_h) {
        return Err(Fail::malformed(
            "the image header does not match its pixels",
        ));
    }
    let mut warnings: Vec<Value> = Vec::new();

    // Optional downscale: a copy at most max_dimension on its longer side, never upscaled.
    let (luma, w, h, scale) = if let Some(m) = max_dimension
        && width.max(height) > m
    {
        warn(&mut warnings, "downscaled");
        let ratio = m as f64 / width.max(height) as f64;
        let nw = ((width as f64) * ratio).round().max(1.0) as u32;
        let nh = ((height as f64) * ratio).round().max(1.0) as u32;
        let small = color.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
        (
            luma_of(&small),
            nw,
            nh,
            Some((width as f64 / nw as f64, height as f64 / nh as f64)),
        )
    } else {
        (luma_of(&color), width, height, None)
    };
    drop(color);

    let hints = DecodeHints {
        TryHarder: Some(o.try_harder.unwrap_or(false)),
        AlsoInverted: Some(o.inverted.unwrap_or(false)),
        PossibleFormats: possible,
        ..DecodeHints::default()
    };

    let source = Luma8Source::new_with_slice(&luma, w, h)
        .map_err(|_| Fail::malformed("the image could not be read as pixels"))?;
    let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
    let found: Result<Vec<RXingResult>, _> = if multiple {
        let reader = MultiUseMultiFormatReader::default();
        let mut scanner = GenericMultipleBarcodeReader::new(reader);
        scanner.decode_multiple_with_hints(&mut bitmap, &hints)
    } else {
        let mut reader = MultiFormatReader::default();
        reader
            .decode_with_hints(&mut bitmap, &hints)
            .map(|r| vec![r])
    };
    let results = found.unwrap_or_default();

    let mut codes: Vec<Value> = Vec::new();
    let mut truncated = false;
    for (index, r) in results.iter().enumerate() {
        if index >= limits.max_results || codes.len() >= max_results {
            truncated = true;
            warn(&mut warnings, "results_truncated");
            break;
        }
        let Some(name) = format_name(r.getBarcodeFormat()) else {
            warn(&mut warnings, "unsupported_format");
            continue;
        };
        codes.push(code_json(name, r, limits, scale, &mut warnings));
    }

    // `width`/`height` are the original image's pixels; with `max_dimension` the image was
    // decoded at `decoded_width` x `decoded_height` and the result points were mapped back.
    let mut image = json!({
        "format": container,
        "width": orig_w,
        "height": orig_h,
        "frames": 1,
    });
    if scale.is_some() {
        image["decoded"] = json!(false);
        image["decoded_width"] = json!(w);
        image["decoded_height"] = json!(h);
    } else {
        image["decoded"] = json!(true);
    }
    let body = json!({
        "image": image,
        "codes": codes,
        "warnings": warnings,
        "truncated": truncated,
        "engine": {"name": ENGINE_NAME, "version": ENGINE_VERSION},
    });
    Ok(Output::json(body))
}

/// Luma8 plane from the RGB channels (BT.601 weights), one byte per pixel.
fn luma_of(img: &image::DynamicImage) -> Vec<u8> {
    let rgb = img.to_rgb8();
    let mut out = Vec::with_capacity((rgb.width() * rgb.height()) as usize);
    for p in rgb.pixels() {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        out.push(
            (0.299 * r + 0.587 * g + 0.114 * b)
                .round()
                .clamp(0.0, 255.0) as u8,
        );
    }
    out
}

/// Round a coordinate to three decimals: rxing's detectors return `f32` pixel positions.
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn bounded(s: &str, limits: &Limits, warnings: &mut Vec<Value>) -> Value {
    if s.len() > limits.max_metadata_value_bytes {
        warn(warnings, "metadata_truncated");
        let mut cut = limits.max_metadata_value_bytes;
        while cut > 0 && !s.is_char_boundary(cut) {
            cut -= 1;
        }
        return json!(format!("{}…", &s[..cut]));
    }
    json!(s)
}

fn code_json(
    name: &'static str,
    r: &RXingResult,
    limits: &Limits,
    scale: Option<(f64, f64)>,
    warnings: &mut Vec<Value>,
) -> Value {
    let raw = r.getRawBytes();
    let text = r.getText();
    let mut code_text: Option<String> = None;
    let mut code_text_encoding: Option<&'static str> = None;
    let mut code_raw: Option<Value> = None;
    let mut text_truncated = false;
    let mut payload_truncated = false;

    if raw.len() > limits.max_payload_bytes || text.len() > limits.max_payload_bytes {
        // Over the per-payload bound: the payload is refused whole, never cut in a way that
        // changes its meaning. `text_truncated` makes the omission visible.
        warn(warnings, "payload_too_large");
        payload_truncated = true;
    } else {
        let mut t = text.to_string();
        if t.chars().count() > limits.max_text_chars {
            t = t.chars().take(limits.max_text_chars).collect();
            text_truncated = true;
            warn(warnings, "text_truncated");
        }
        code_text = Some(t);
        let mut latin1 =
            text.chars().count() == raw.len() && text.chars().all(|c| (c as u32) <= 0xff);
        if raw.is_empty() {
            // No byte segment (a 1D numeric code, a QR numeric/alphanumeric mode): the decoded
            // text is ASCII.
            latin1 = text.is_ascii();
        }
        code_text_encoding = Some(if latin1 { "latin-1" } else { "utf-8" });
        if !raw.is_empty() {
            let cut = raw.len() > limits.max_raw_bytes;
            let bytes = if cut {
                &raw[..limits.max_raw_bytes]
            } else {
                raw
            };
            if cut {
                warn(warnings, "raw_truncated");
            }
            code_raw = Some(json!({
                "base64": b64(bytes),
                "bytes": raw.len(),
                "encoded_bytes": bytes.len(),
                "truncated": cut,
                "bits": r.getNumBits(),
                "encoding": if latin1 { "latin-1" } else { "utf-8" },
            }));
            // The character encoding of `text`: rxing decodes QR byte segments as UTF-8 when
            // the bytes are valid UTF-8 and as ISO-8859-1 otherwise; a text whose characters
            // map 1:1 onto the raw bytes is labelled latin-1, anything else is UTF-8.
            code_text_encoding = Some(if latin1 { "latin-1" } else { "utf-8" });
        }
    }

    let mut points: Vec<Value> = Vec::new();
    for p in r.getPoints() {
        let (x, y) = match scale {
            Some((sx, sy)) => (p.x as f64 * sx, p.y as f64 * sy),
            None => (p.x as f64, p.y as f64),
        };
        points.push(json!({"x": round3(x), "y": round3(y)}));
    }

    let mut meta = serde_json::Map::new();
    let mut orientation = Value::Null;
    let mut inverted = false;
    for (k, v) in r.getRXingResultMetadata() {
        match (k, v) {
            (RXingResultMetadataType::ORIENTATION, RXingResultMetadataValue::Orientation(i)) => {
                orientation = json!(i);
            }
            (RXingResultMetadataType::IS_INVERTED, RXingResultMetadataValue::IsInverted(b)) => {
                inverted = *b;
            }
            (
                RXingResultMetadataType::ERROR_CORRECTION_LEVEL,
                RXingResultMetadataValue::ErrorCorrectionLevel(s),
            ) => {
                meta.insert(
                    "error_correction_level".into(),
                    bounded(s, limits, warnings),
                );
            }
            (
                RXingResultMetadataType::SYMBOLOGY_IDENTIFIER,
                RXingResultMetadataValue::SymbologyIdentifier(s),
            ) => {
                meta.insert("symbology_identifier".into(), bounded(s, limits, warnings));
            }
            (
                RXingResultMetadataType::POSSIBLE_COUNTRY,
                RXingResultMetadataValue::PossibleCountry(s),
            ) => {
                meta.insert("possible_country".into(), bounded(s, limits, warnings));
            }
            (
                RXingResultMetadataType::SUGGESTED_PRICE,
                RXingResultMetadataValue::SuggestedPrice(s),
            ) => {
                meta.insert("suggested_price".into(), bounded(s, limits, warnings));
            }
            (
                RXingResultMetadataType::UPC_EAN_EXTENSION,
                RXingResultMetadataValue::UpcEanExtension(s),
            ) => {
                meta.insert("upc_ean_extension".into(), bounded(s, limits, warnings));
            }
            (RXingResultMetadataType::ISSUE_NUMBER, RXingResultMetadataValue::IssueNumber(i)) => {
                meta.insert("issue_number".into(), json!(i));
            }
            (
                RXingResultMetadataType::STRUCTURED_APPEND_SEQUENCE,
                RXingResultMetadataValue::StructuredAppendSequence(i),
            ) => {
                meta.insert("structured_append_sequence".into(), json!(i));
            }
            (
                RXingResultMetadataType::STRUCTURED_APPEND_PARITY,
                RXingResultMetadataValue::StructuredAppendParity(i),
            ) => {
                meta.insert("structured_append_parity".into(), json!(i));
            }
            (RXingResultMetadataType::IS_MIRRORED, RXingResultMetadataValue::IsMirrored(b)) => {
                meta.insert("mirrored".into(), json!(b));
            }
            (RXingResultMetadataType::CONTENT_TYPE, RXingResultMetadataValue::ContentType(s)) => {
                meta.insert("content_type".into(), bounded(s, limits, warnings));
            }
            (
                RXingResultMetadataType::BYTE_SEGMENTS,
                RXingResultMetadataValue::ByteSegments(segs),
            ) => {
                let total: usize = segs.iter().map(Vec::len).sum();
                if total <= limits.max_raw_bytes {
                    let list: Vec<String> = segs.iter().map(|s| b64(s)).collect();
                    meta.insert("byte_segments_base64".into(), json!(list));
                    meta.insert("byte_segments_bytes".into(), json!(total));
                } else {
                    warn(warnings, "metadata_truncated");
                }
            }
            (RXingResultMetadataType::OTHER, RXingResultMetadataValue::OTHER(s)) => {
                meta.insert("other".into(), bounded(s, limits, warnings));
            }
            _ => warn(warnings, "metadata_truncated"),
        }
    }

    json!({
        "format": name,
        "text": code_text,
        "encoding": code_text_encoding,
        "raw": code_raw,
        "points": points,
        "orientation": orientation,
        "inverted": inverted,
        "metadata": meta,
        "text_truncated": text_truncated || payload_truncated,
        "payload_truncated": payload_truncated,
    })
}
