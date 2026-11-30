//! Owned C projections and JSON/step entry points for the core's low-level reads.
use super::*;
use openxcvr::core::types::management::ReadEffect;
use xcvr::{underneath::effect_name, FieldData, FieldReading, Page, PageSet, RawPage};

// Every borrowed pointer addresses a boxed allocation retained by this result.
// In particular a page nested in a set must not be freed separately.
#[derive(Default)]
struct Buffers {
    bytes: Vec<Box<[u8]>>,
    effects: Vec<Box<[openxcvr_unified_text]>>,
    masks: Vec<Box<[openxcvr_unified_write_only_bits]>>,
    pages: Vec<Box<[openxcvr_unified_raw_page]>>,
    omitted: Vec<Box<[openxcvr_unified_omitted_page]>>,
}
fn keep<T>(owner: &mut Vec<Box<[T]>>, data: Vec<T>) -> (*const T, usize) {
    if data.is_empty() {
        return (ptr::null(), 0);
    }
    let data = data.into_boxed_slice();
    let span = (data.as_ptr(), data.len());
    owner.push(data);
    span
}
impl Buffers {
    fn bytes(&mut self, bytes: Vec<u8>) -> openxcvr_unified_bytes {
        let (data, len) = keep(&mut self.bytes, bytes);
        openxcvr_unified_bytes { data, len }
    }
    fn text(&mut self, text: &str) -> openxcvr_unified_text {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        openxcvr_unified_text {
            data: self.bytes(bytes).data.cast(),
            len: text.len(),
        }
    }
    fn optional_text(&mut self, text: Option<&str>) -> openxcvr_unified_text {
        text.map_or(
            openxcvr_unified_text {
                data: ptr::null(),
                len: 0,
            },
            |s| self.text(s),
        )
    }
    fn effects(&mut self, effects: Vec<ReadEffect>) -> (*const openxcvr_unified_text, usize) {
        let values = effects
            .into_iter()
            .map(|e| self.text(effect_name(e)))
            .collect();
        keep(&mut self.effects, values)
    }
    fn omitted(
        &mut self,
        bank: u8,
        page: Page,
        effects: Vec<ReadEffect>,
        instead: Option<&str>,
        reason: Option<&str>,
    ) -> openxcvr_unified_omitted_page {
        let (effects, effect_count) = self.effects(effects);
        openxcvr_unified_omitted_page {
            bank,
            page: self.text(&page.label()),
            effects,
            effect_count,
            use_instead: self.optional_text(instead),
            reason: self.optional_text(reason),
        }
    }
    fn raw_page(&mut self, page: RawPage) -> Result<openxcvr_unified_raw_page> {
        let (effects, effect_count) = self.effects(page.effects);
        let (write_only, write_only_count) = keep(
            &mut self.masks,
            page.write_only
                .into_iter()
                .map(|v| openxcvr_unified_write_only_bits {
                    offset: v.offset,
                    mask: v.mask,
                })
                .collect(),
        );
        Ok(openxcvr_unified_raw_page {
            size: size_of::<openxcvr_unified_raw_page>(),
            version: OPENXCVR_UNIFIED_RAW_PAGE_VERSION,
            standard: standard(page.standard)?,
            bank: page.bank,
            offset: page.offset,
            page: self.text(&page.page.label()),
            bytes: self.bytes(page.bytes),
            write_only,
            write_only_count,
            effects,
            effect_count,
        })
    }
}
#[repr(C)]
struct OwnedResult<T> {
    public: T,
    _buffers: Buffers,
}
fn own<T>(value: impl FnOnce(&mut Buffers) -> Result<T>) -> Result<*mut T> {
    let mut buffers = Buffers::default();
    let public = value(&mut buffers)?;
    Ok(Box::into_raw(Box::new(OwnedResult {
        public,
        _buffers: buffers,
    }))
    .cast())
}
fn project_field(value: FieldReading) -> Result<*mut openxcvr_unified_field> {
    own(|owner| {
        // All members are plain C scalars or nullable pointers.
        let mut result: openxcvr_unified_field = unsafe { std::mem::zeroed() };
        result.size = size_of::<openxcvr_unified_field>();
        result.version = OPENXCVR_UNIFIED_FIELD_VERSION;
        result.standard = standard(value.standard)?;
        result.name = owner.text(value.name);
        result.lane = value.lane.unwrap_or_default();
        result.unit = owner.optional_text(value.unit);
        result.page_id = owner.text(value.location.page_id);
        result.page = owner.text(&value.location.page.label());
        result.bank = value.location.bank;
        result.offset = value.location.offset;
        result.len = value.location.len;
        result.bit_offset = value.location.bit_offset;
        result.bit_width = value.location.bit_width;
        result.raw = owner.bytes(value.raw);
        result.kind = match value.value {
            FieldData::Scaled(v) => {
                result.scaled = v;
                OPENXCVR_UNIFIED_FIELD_KIND_SCALED
            }
            FieldData::Raw(v) => {
                result.raw_code = v;
                OPENXCVR_UNIFIED_FIELD_KIND_RAW
            }
            FieldData::Text(v) => {
                result.text = owner.text(&v);
                OPENXCVR_UNIFIED_FIELD_KIND_TEXT
            }
            FieldData::Bytes(v) => {
                result.bytes = owner.bytes(v);
                OPENXCVR_UNIFIED_FIELD_KIND_BYTES
            }
        };
        Ok(result)
    })
}
fn project_page(value: RawPage) -> Result<*mut openxcvr_unified_raw_page> {
    own(|owner| owner.raw_page(value))
}
fn project_family(value: PageSet) -> Result<*mut openxcvr_unified_page_set> {
    own(|owner| {
        let pages = value
            .pages
            .into_iter()
            .map(|p| owner.raw_page(p))
            .collect::<Result<_>>()?;
        let left_out = value
            .left_out
            .into_iter()
            .map(|p| {
                owner.omitted(
                    p.bank,
                    p.page,
                    p.effects,
                    p.use_instead.map(|_| "family_clearing()"),
                    None,
                )
            })
            .collect();
        let absent = value
            .absent
            .into_iter()
            .map(|(bank, page)| owner.omitted(bank, page, vec![], None, None))
            .collect();
        let unresolved = value
            .unresolved
            .into_iter()
            .map(|p| owner.omitted(p.bank, p.page, vec![], None, Some(p.reason.as_str())))
            .collect();
        let (pages, pages_count) = keep(&mut owner.pages, pages);
        let (left_out, left_out_count) = keep(&mut owner.omitted, left_out);
        let (absent, absent_count) = keep(&mut owner.omitted, absent);
        let (unresolved, unresolved_count) = keep(&mut owner.omitted, unresolved);
        Ok(openxcvr_unified_page_set {
            size: size_of::<openxcvr_unified_page_set>(),
            version: OPENXCVR_UNIFIED_PAGE_SET_VERSION,
            standard: standard(value.standard)?,
            pages,
            pages_count,
            left_out,
            left_out_count,
            absent,
            absent_count,
            unresolved,
            unresolved_count,
        })
    })
}
unsafe fn page_arg(label: *const c_char) -> Result<Page> {
    Page::from_label(text_arg(label, "page label")?).ok_or_else(|| invalid("Unknown page label"))
}
fn lane_arg(lane: u16) -> Option<u16> {
    std::num::NonZeroU16::new(lane).map(|v| v.get())
}
fn step_result(step: xcvr::Step) -> Result<xcvr::Step> {
    Ok(step)
}

macro_rules! exports {
    ($read:ident, $json:ident, $begin:ident, $ty:ty, $project:ident, $encode:path,
     $direct:ident, $step:ident, $step_result:ident; $( $arg:ident: $arg_ty:ty => $val:expr ),*) => {
        #[no_mangle]
        pub unsafe extern "C" fn $read(p: *mut openxcvr_unified_xcvr, $($arg: $arg_ty,)* out: *mut *mut $ty, err: *mut *mut openxcvr_unified_error) -> i32 {
            typed(out, err, || handle(p, |h| $project(h.$direct($($val),*)?)))
        }
        #[no_mangle]
        pub unsafe extern "C" fn $json(p: *mut openxcvr_unified_xcvr, $($arg: $arg_ty,)* out: *mut *mut c_char, len: *mut usize) -> i32 {
            json_output(out, len, || handle(p, |h| $encode(&h.$direct($($val),*)?)))
        }
        #[no_mangle]
        pub unsafe extern "C" fn $begin(p: *const openxcvr_unified_xcvr, $($arg: $arg_ty,)* out: *mut *mut openxcvr_unified_step, err: *mut *mut openxcvr_unified_error) -> i32 {
            typed(out, err, || handle(p, |h| $step_result(h.$step($($val),*)).map(own_step)))
        }
    }
}
exports!(openxcvr_unified_read_field, openxcvr_unified_read_field_json, openxcvr_unified_begin_field,
    openxcvr_unified_field, project_field, json::field, field, begin_field, std_identity;
    name: *const c_char => text_arg(name, "field name")?, lane: u16 => lane_arg(lane));
exports!(openxcvr_unified_read_field_clearing, openxcvr_unified_read_field_clearing_json, openxcvr_unified_begin_field_clearing,
    openxcvr_unified_field, project_field, json::field, field_clearing, begin_field_clearing, std_identity;
    name: *const c_char => text_arg(name, "field name")?, lane: u16 => lane_arg(lane));
exports!(openxcvr_unified_read_raw_page, openxcvr_unified_read_raw_page_json, openxcvr_unified_begin_raw_page,
    openxcvr_unified_raw_page, project_page, json::raw_page, raw_page, begin_raw_page, std_identity;
    bank: u8 => bank, page: *const c_char => page_arg(page)?);
exports!(openxcvr_unified_read_raw_page_clearing, openxcvr_unified_read_raw_page_clearing_json, openxcvr_unified_begin_raw_page_clearing,
    openxcvr_unified_raw_page, project_page, json::raw_page, raw_page_clearing, begin_raw_page_clearing, std_identity;
    bank: u8 => bank, page: *const c_char => page_arg(page)?);
exports!(openxcvr_unified_read_family, openxcvr_unified_read_family_json, openxcvr_unified_begin_family,
    openxcvr_unified_page_set, project_family, json::page_set, family_pages, begin_family_pages, step_result;);
exports!(openxcvr_unified_read_family_clearing, openxcvr_unified_read_family_clearing_json, openxcvr_unified_begin_family_clearing,
    openxcvr_unified_page_set, project_family, json::page_set, family_pages_clearing, begin_family_pages_clearing, step_result;);
use std::convert::identity as std_identity;

macro_rules! free {
    ($name:ident, $ty:ty) => {
        #[no_mangle]
        pub unsafe extern "C" fn $name(value: *mut $ty) {
            swallow(|| {
                if !value.is_null() {
                    drop(Box::from_raw(value.cast::<OwnedResult<$ty>>()));
                }
            });
        }
    };
}
free!(openxcvr_unified_field_free, openxcvr_unified_field);
free!(openxcvr_unified_raw_page_free, openxcvr_unified_raw_page);
free!(openxcvr_unified_page_set_free, openxcvr_unified_page_set);
