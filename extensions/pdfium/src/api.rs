//! Dynamic PDFium bindings: only the passive read entry points this worker uses. Nothing here
//! can save, edit, execute document JavaScript, run form actions or follow links; the loaded
//! library is the non-V8 build, so scripting is not compiled in at all.
#![allow(non_snake_case, non_camel_case_types, clippy::too_many_arguments)]

use libloading::Library;
use std::ffi::{c_char, c_double, c_float, c_int, c_uint, c_ulong, c_void};

pub type H = *mut c_void;
pub type WChar = u16;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct RectF {
    pub left: c_float,
    pub top: c_float,
    pub right: c_float,
    pub bottom: c_float,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct QuadF {
    pub x1: c_float,
    pub y1: c_float,
    pub x2: c_float,
    pub y2: c_float,
    pub x3: c_float,
    pub y3: c_float,
    pub x4: c_float,
    pub y4: c_float,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct ImageMeta {
    pub width: c_uint,
    pub height: c_uint,
    pub horizontal_dpi: c_float,
    pub vertical_dpi: c_float,
    pub bits_per_pixel: c_uint,
    pub colorspace: c_int,
    pub marked_content_id: c_int,
}
#[repr(C)]
pub struct LibraryConfig {
    pub version: c_int,
    pub user_font_paths: *const *const c_char,
    pub isolate: *mut c_void,
    pub v8_embedder_slot: c_uint,
    pub platform: *mut c_void,
    pub renderer_type: c_int,
}

macro_rules! api {
    ($( fn $name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?; )*) => {
        pub struct Api {
            _lib: Library,
            $(pub $name: unsafe extern "C" fn($($ty),*) $(-> $ret)?,)*
        }
        impl Api {
            /// # Safety
            /// Loads and calls into a native library; the path must be the bundled PDFium.
            pub unsafe fn load(path: &std::path::Path) -> Result<Api, String> {
                let lib = unsafe { Library::new(path) }.map_err(|e| format!("cannot load the PDF runtime: {e}"))?;
                $(
                    let $name = *unsafe {
                        lib.get::<unsafe extern "C" fn($($ty),*) $(-> $ret)?>(concat!(stringify!($name), "\0").as_bytes())
                    }.map_err(|e| format!("the PDF runtime lacks {}: {e}", stringify!($name)))?;
                )*
                Ok(Api { _lib: lib, $($name,)* })
            }
        }
    };
}

api! {
    fn FPDF_InitLibraryWithConfig(config: *const LibraryConfig);
    fn FPDF_DestroyLibrary();
    fn FPDF_LoadMemDocument64(data: *const c_void, size: usize, password: *const c_char) -> H;
    fn FPDF_CloseDocument(doc: H);
    fn FPDF_GetLastError() -> c_ulong;
    fn FPDF_GetPageCount(doc: H) -> c_int;
    fn FPDF_LoadPage(doc: H, index: c_int) -> H;
    fn FPDF_ClosePage(page: H);
    fn FPDF_GetPageWidthF(page: H) -> c_float;
    fn FPDF_GetPageHeightF(page: H) -> c_float;
    fn FPDFPage_GetRotation(page: H) -> c_int;
    fn FPDF_GetFileVersion(doc: H, version: *mut c_int) -> c_int;
    fn FPDF_GetDocPermissions(doc: H) -> c_ulong;
    fn FPDF_GetSecurityHandlerRevision(doc: H) -> c_int;
    fn FPDF_GetMetaText(doc: H, tag: *const c_char, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_GetPageLabel(doc: H, index: c_int, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFPage_GetMediaBox(page: H, l: *mut c_float, b: *mut c_float, r: *mut c_float, t: *mut c_float) -> c_int;
    fn FPDFPage_GetCropBox(page: H, l: *mut c_float, b: *mut c_float, r: *mut c_float, t: *mut c_float) -> c_int;
    fn FPDFPage_GetBleedBox(page: H, l: *mut c_float, b: *mut c_float, r: *mut c_float, t: *mut c_float) -> c_int;
    fn FPDFPage_GetTrimBox(page: H, l: *mut c_float, b: *mut c_float, r: *mut c_float, t: *mut c_float) -> c_int;
    fn FPDFPage_GetArtBox(page: H, l: *mut c_float, b: *mut c_float, r: *mut c_float, t: *mut c_float) -> c_int;
    fn FPDFPage_HasTransparency(page: H) -> c_int;
    fn FPDFCatalog_IsTagged(doc: H) -> c_int;
    fn FPDF_GetFormType(doc: H) -> c_int;
    fn FPDF_GetSignatureCount(doc: H) -> c_int;
    fn FPDF_RenderPageBitmap(bitmap: H, page: H, sx: c_int, sy: c_int, w: c_int, h: c_int, rotate: c_int, flags: c_int);
    fn FPDFBitmap_Create(w: c_int, h: c_int, alpha: c_int) -> H;
    fn FPDFBitmap_FillRect(bitmap: H, l: c_int, t: c_int, w: c_int, h: c_int, color: c_ulong) -> c_int;
    fn FPDFBitmap_GetBuffer(bitmap: H) -> *mut c_void;
    fn FPDFBitmap_GetStride(bitmap: H) -> c_int;
    fn FPDFBitmap_GetWidth(bitmap: H) -> c_int;
    fn FPDFBitmap_GetHeight(bitmap: H) -> c_int;
    fn FPDFBitmap_GetFormat(bitmap: H) -> c_int;
    fn FPDFBitmap_Destroy(bitmap: H);
    fn FPDF_PageToDevice(page: H, sx: c_int, sy: c_int, w: c_int, h: c_int, rotate: c_int, px: c_double, py: c_double, dx: *mut c_int, dy: *mut c_int) -> c_int;
    fn FPDF_DeviceToPage(page: H, sx: c_int, sy: c_int, w: c_int, h: c_int, rotate: c_int, dx: c_int, dy: c_int, px: *mut c_double, py: *mut c_double) -> c_int;
    fn FPDFText_LoadPage(page: H) -> H;
    fn FPDFText_ClosePage(text: H);
    fn FPDFText_CountChars(text: H) -> c_int;
    fn FPDFText_GetText(text: H, start: c_int, count: c_int, out: *mut WChar) -> c_int;
    fn FPDFText_GetBoundedText(text: H, l: c_double, t: c_double, r: c_double, b: c_double, out: *mut WChar, len: c_int) -> c_int;
    fn FPDFText_GetCharBox(text: H, index: c_int, l: *mut c_double, r: *mut c_double, b: *mut c_double, t: *mut c_double) -> c_int;
    fn FPDFText_GetUnicode(text: H, index: c_int) -> c_uint;
    fn FPDFText_GetFontSize(text: H, index: c_int) -> c_double;
    fn FPDFText_CountRects(text: H, start: c_int, count: c_int) -> c_int;
    fn FPDFText_GetRect(text: H, index: c_int, l: *mut c_double, t: *mut c_double, r: *mut c_double, b: *mut c_double) -> c_int;
    fn FPDFText_FindStart(text: H, what: *const WChar, flags: c_ulong, start: c_int) -> H;
    fn FPDFText_FindNext(search: H) -> c_int;
    fn FPDFText_FindClose(search: H);
    fn FPDFText_GetSchResultIndex(search: H) -> c_int;
    fn FPDFText_GetSchCount(search: H) -> c_int;
    fn FPDFLink_LoadWebLinks(text: H) -> H;
    fn FPDFLink_CountWebLinks(links: H) -> c_int;
    fn FPDFLink_GetURL(links: H, index: c_int, out: *mut WChar, len: c_int) -> c_int;
    fn FPDFLink_CountRects(links: H, index: c_int) -> c_int;
    fn FPDFLink_GetRect(links: H, index: c_int, rect: c_int, l: *mut c_double, t: *mut c_double, r: *mut c_double, b: *mut c_double) -> c_int;
    fn FPDFLink_CloseWebLinks(links: H);
    fn FPDFLink_Enumerate(page: H, start: *mut c_int, link: *mut H) -> c_int;
    fn FPDFLink_GetAnnotRect(link: H, rect: *mut RectF) -> c_int;
    fn FPDFLink_GetDest(doc: H, link: H) -> H;
    fn FPDFLink_GetAction(link: H) -> H;
    fn FPDFBookmark_GetFirstChild(doc: H, bookmark: H) -> H;
    fn FPDFBookmark_GetNextSibling(doc: H, bookmark: H) -> H;
    fn FPDFBookmark_GetTitle(bookmark: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFBookmark_GetDest(doc: H, bookmark: H) -> H;
    fn FPDFBookmark_GetAction(bookmark: H) -> H;
    fn FPDFAction_GetType(action: H) -> c_ulong;
    fn FPDFAction_GetDest(doc: H, action: H) -> H;
    fn FPDFAction_GetURIPath(doc: H, action: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAction_GetFilePath(action: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFDest_GetDestPageIndex(doc: H, dest: H) -> c_int;
    fn FPDFDest_GetLocationInPage(dest: H, has_x: *mut c_int, has_y: *mut c_int, has_zoom: *mut c_int, x: *mut c_float, y: *mut c_float, zoom: *mut c_float) -> c_int;
    fn FPDFPage_GetAnnotCount(page: H) -> c_int;
    fn FPDFPage_GetAnnot(page: H, index: c_int) -> H;
    fn FPDFPage_CloseAnnot(annot: H);
    fn FPDFAnnot_GetSubtype(annot: H) -> c_int;
    fn FPDFAnnot_GetRect(annot: H, rect: *mut RectF) -> c_int;
    fn FPDFAnnot_GetFlags(annot: H) -> c_int;
    fn FPDFAnnot_HasKey(annot: H, key: *const c_char) -> c_int;
    fn FORM_OnAfterLoadPage(page: H, form: H);
    fn FORM_OnBeforeClosePage(page: H, form: H);
    fn FPDFAnnot_GetStringValue(annot: H, key: *const c_char, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAnnot_GetColor(annot: H, kind: c_int, r: *mut c_uint, g: *mut c_uint, b: *mut c_uint, a: *mut c_uint) -> c_int;
    fn FPDFAnnot_CountAttachmentPoints(annot: H) -> usize;
    fn FPDFAnnot_GetAttachmentPoints(annot: H, index: usize, quad: *mut QuadF) -> c_int;
    fn FPDFAnnot_GetLink(annot: H) -> H;
    fn FPDFAnnot_GetFormFieldType(form: H, annot: H) -> c_int;
    fn FPDFAnnot_GetFormFieldName(form: H, annot: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAnnot_GetFormFieldAlternateName(form: H, annot: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAnnot_GetFormFieldValue(form: H, annot: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAnnot_GetFormFieldFlags(form: H, annot: H) -> c_int;
    fn FPDFAnnot_GetFormFieldExportValue(form: H, annot: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAnnot_GetOptionCount(form: H, annot: H) -> c_int;
    fn FPDFAnnot_GetOptionLabel(form: H, annot: H, index: c_int, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAnnot_IsOptionSelected(form: H, annot: H, index: c_int) -> c_int;
    fn FPDFAnnot_IsChecked(form: H, annot: H) -> c_int;
    fn FPDFDOC_InitFormFillEnvironment(doc: H, info: *mut c_void) -> H;
    fn FPDFDOC_ExitFormFillEnvironment(form: H);
    fn FPDFDoc_GetAttachmentCount(doc: H) -> c_int;
    fn FPDFDoc_GetAttachment(doc: H, index: c_int) -> H;
    fn FPDFAttachment_GetName(att: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAttachment_HasKey(att: H, key: *const c_char) -> c_int;
    fn FPDFAttachment_GetStringValue(att: H, key: *const c_char, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFAttachment_GetFile(att: H, buf: *mut c_void, len: c_ulong, out_len: *mut c_ulong) -> c_int;
    fn FPDF_GetSignatureObject(doc: H, index: c_int) -> H;
    fn FPDFSignatureObj_GetContents(sig: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFSignatureObj_GetByteRange(sig: H, buf: *mut c_int, len: c_ulong) -> c_ulong;
    fn FPDFSignatureObj_GetSubFilter(sig: H, buf: *mut c_char, len: c_ulong) -> c_ulong;
    fn FPDFSignatureObj_GetReason(sig: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFSignatureObj_GetTime(sig: H, buf: *mut c_char, len: c_ulong) -> c_ulong;
    fn FPDFSignatureObj_GetDocMDPPermission(sig: H) -> c_uint;
    fn FPDF_StructTree_GetForPage(page: H) -> H;
    fn FPDF_StructTree_Close(tree: H);
    fn FPDF_StructTree_CountChildren(tree: H) -> c_int;
    fn FPDF_StructTree_GetChildAtIndex(tree: H, index: c_int) -> H;
    fn FPDF_StructElement_GetType(el: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_StructElement_GetTitle(el: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_StructElement_GetAltText(el: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_StructElement_GetActualText(el: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_StructElement_GetID(el: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_StructElement_GetLang(el: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDF_StructElement_GetMarkedContentID(el: H) -> c_int;
    fn FPDF_StructElement_CountChildren(el: H) -> c_int;
    fn FPDF_StructElement_GetChildAtIndex(el: H, index: c_int) -> H;
    fn FPDFPage_CountObjects(page: H) -> c_int;
    fn FPDFPage_GetObject(page: H, index: c_int) -> H;
    fn FPDFPageObj_GetType(obj: H) -> c_int;
    fn FPDFPageObj_GetBounds(obj: H, l: *mut c_float, b: *mut c_float, r: *mut c_float, t: *mut c_float) -> c_int;
    fn FPDFFormObj_CountObjects(obj: H) -> c_int;
    fn FPDFFormObj_GetObject(obj: H, index: c_ulong) -> H;
    fn FPDFImageObj_GetBitmap(obj: H) -> H;
    fn FPDFImageObj_GetImageDataRaw(obj: H, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFImageObj_GetImageFilterCount(obj: H) -> c_int;
    fn FPDFImageObj_GetImageFilter(obj: H, index: c_int, buf: *mut c_void, len: c_ulong) -> c_ulong;
    fn FPDFImageObj_GetImageMetadata(obj: H, page: H, meta: *mut ImageMeta) -> c_int;
}

/// Decode a UTF-16LE buffer of `bytes` bytes (as most PDFium getters return it).
pub fn utf16_bytes(buf: &[u8]) -> String {
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// The two-call convention of PDFium's byte-length getters: ask for the size, allocate, read.
/// `max` bounds what one string may cost.
pub fn wide_string(max: usize, f: impl Fn(*mut c_void, c_ulong) -> c_ulong) -> Option<String> {
    let need = f(std::ptr::null_mut(), 0) as usize;
    if need <= 2 || need > max {
        return None;
    }
    let mut buf = vec![0u8; need];
    let got = f(buf.as_mut_ptr().cast(), need as c_ulong) as usize;
    (got > 2).then(|| utf16_bytes(&buf[..got.min(need)]))
}

/// Same, for getters that return 7-bit text (URIs, sub-filters, dates).
pub fn narrow_string(max: usize, f: impl Fn(*mut c_void, c_ulong) -> c_ulong) -> Option<String> {
    let need = f(std::ptr::null_mut(), 0) as usize;
    if need <= 1 || need > max {
        return None;
    }
    let mut buf = vec![0u8; need];
    let got = f(buf.as_mut_ptr().cast(), need as c_ulong) as usize;
    let end = buf[..got.min(need)]
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(got.min(need));
    (end > 0).then(|| String::from_utf8_lossy(&buf[..end]).into_owned())
}
