use super::*;

#[test]
fn abi_version_matches_generated_constant() {
    let version: extern "C" fn() -> u32 = openxcvr_unified_abi_version;
    assert_eq!(version(), OPENXCVR_UNIFIED_ABI_VERSION);
}

fn image() -> Vec<u8> {
    include_bytes!("../../../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a0h.bin")
        .to_vec()
}
unsafe fn opened() -> *mut openxcvr_unified_xcvr {
    let bytes = image();
    let mut h = ptr::null_mut();
    assert_eq!(
        openxcvr_unified_open_bytes(
            bytes.as_ptr(),
            bytes.len(),
            ptr::null(),
            &mut h,
            ptr::null_mut()
        ),
        0
    );
    h
}
unsafe fn error_status(status: i32, error: *mut openxcvr_unified_error, expected: i32) {
    assert_eq!(status, expected);
    assert!(!error.is_null());
    assert_eq!((*error).kind, expected);
    assert!((*error).message.len > 0);
    let mut text = ptr::null_mut();
    let mut len = usize::MAX;
    assert_eq!(
        openxcvr_unified_error_to_json(error, &mut text, &mut len),
        0
    );
    let json = CStr::from_ptr(text).to_str().unwrap();
    assert_eq!(len, json.len());
    assert!(json.starts_with("{\"kind\":"));
    openxcvr_unified_string_free(text);
    openxcvr_unified_error_free(error);
}
#[test]
fn error_kind_codes_are_complete() {
    assert_eq!(ERROR_KINDS.len(), ErrorKind::ALL.len());
    for (index, kind) in ErrorKind::ALL.iter().enumerate() {
        assert_eq!(error_kind_code(kind.as_str()), Some(index as i32 + 1));
        assert_eq!(ERROR_KINDS[index], kind.as_str());
    }
}
#[test]
fn host_side_error_count_projects_lane_and_count() {
    let mut owner = Owned::new(openxcvr_unified_monitoring::new());
    let concept = Concept::HostSideErrorCount;
    let value = leaf(
        &mut owner,
        concept,
        Value::Lanes(vec![xcvr::Lane {
            lane: 3,
            value: Value::Count(42),
        }]),
    )
    .unwrap();
    owner
        .public
        .set(concept_code(concept.name()).unwrap(), value)
        .unwrap();
    assert!(owner.public.has_host_side_error_count);
    let projected: openxcvr_unified_host_side_error_count_lanes =
        owner.public.host_side_error_count;
    assert_eq!(projected.count, 1);
    assert!(!projected.items.is_null());
    // `owner` keeps the generated lane array alive.
    let row = unsafe { &*projected.items };
    assert_eq!((row.lane, row.value), (3, 42));
}
#[test]
fn null_required_pointers_and_failure_initialization() {
    unsafe {
        let mut h = ptr::NonNull::dangling().as_ptr();
        let mut err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_open_path(ptr::null(), ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 8);
        h = ptr::NonNull::dangling().as_ptr();
        err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_open_bytes(ptr::null(), 0, ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 8);
        h = ptr::NonNull::dangling().as_ptr();
        err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_open_transport(ptr::null(), ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 8);
        err = ptr::NonNull::dangling().as_ptr();
        error_status(
            openxcvr_unified_open_bytes(
                image().as_ptr(),
                image().len(),
                ptr::null(),
                ptr::null_mut(),
                &mut err,
            ),
            err,
            8,
        );
        let mut identity = ptr::NonNull::dangling().as_ptr();
        err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_read_identity(ptr::null_mut(), &mut identity, &mut err);
        assert!(identity.is_null());
        error_status(status, err, 8);
        let mut caps = ptr::NonNull::dangling().as_ptr();
        err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_list_capabilities(ptr::null_mut(), &mut caps, &mut err);
        assert!(caps.is_null());
        error_status(status, err, 8);
        let mut cap = openxcvr_unified_capability {
            concept: -1,
            supported: true,
            reason: -1,
        };
        err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_check_support(ptr::null_mut(), 1, &mut cap, &mut err);
        assert_eq!((cap.concept, cap.supported, cap.reason), (0, false, 0));
        error_status(status, err, 8);
        let mut std = openxcvr_unified_standard {
            family: -1,
            reported_revision: 255,
            decoded_major: 255,
            decoded_minor: 255,
            assumed: true,
        };
        assert_eq!(openxcvr_unified_get_standard(ptr::null(), &mut std), 8);
        assert_eq!(
            (
                std.family,
                std.reported_revision,
                std.decoded_major,
                std.decoded_minor,
                std.assumed
            ),
            (0, 0, 0, 0, false)
        );
        let h = opened();
        assert_eq!(openxcvr_unified_get_standard(h, ptr::null_mut()), 8);
        err = ptr::NonNull::dangling().as_ptr();
        error_status(
            openxcvr_unified_read_identity(h, ptr::null_mut(), &mut err),
            err,
            8,
        );
        err = ptr::NonNull::dangling().as_ptr();
        error_status(
            openxcvr_unified_list_capabilities(h, ptr::null_mut(), &mut err),
            err,
            8,
        );
        err = ptr::NonNull::dangling().as_ptr();
        error_status(
            openxcvr_unified_check_support(h, 1, ptr::null_mut(), &mut err),
            err,
            8,
        );
        err = ptr::NonNull::dangling().as_ptr();
        error_status(
            openxcvr_unified_check_support(h, -99, &mut cap, &mut err),
            err,
            8,
        );
        openxcvr_unified_close(h);
        openxcvr_unified_close(ptr::null_mut());
        openxcvr_unified_identity_free(ptr::null_mut());
        openxcvr_unified_capability_list_free(ptr::null_mut());
        openxcvr_unified_error_free(ptr::null_mut());
        openxcvr_unified_string_free(ptr::null_mut());
    }
}
#[test]
fn panic_is_invalid_data_with_owned_error_and_json() {
    unsafe {
        let mut out: *mut u8 = ptr::NonNull::dangling().as_ptr();
        let mut error = ptr::NonNull::dangling().as_ptr();
        assert_eq!(typed(&mut out, &mut error, || panic!("test panic")), 5);
        assert!(out.is_null());
        assert_eq!(
            CStr::from_ptr((*error).message.data).to_str().unwrap(),
            "internal error"
        );
        error_status(5, error, 5);
        let mut json = ptr::NonNull::dangling().as_ptr();
        let mut len = usize::MAX;
        assert_eq!(
            json_output(&mut json, &mut len, || panic!("test JSON panic")),
            5
        );
        assert_eq!(
            CStr::from_ptr(json).to_str().unwrap(),
            "{\"kind\":\"invalid_data\",\"message\":\"internal error\"}"
        );
        openxcvr_unified_string_free(json);
        swallow(|| panic!("void panic"));
    }
}
#[test]
fn json_failures_return_one_owned_error_and_initialize_slots() {
    unsafe {
        for call in [
            openxcvr_unified_read_identity_json,
            openxcvr_unified_list_capabilities_json,
        ] {
            let mut json = ptr::NonNull::dangling().as_ptr();
            let mut len = usize::MAX;
            assert_eq!(call(ptr::null_mut(), &mut json, &mut len), 8);
            assert!(CStr::from_ptr(json)
                .to_str()
                .unwrap()
                .contains("\"kind\":\"invalid_request\""));
            assert_eq!(CStr::from_ptr(json).to_bytes().len(), len);
            openxcvr_unified_string_free(json);
            json = ptr::NonNull::dangling().as_ptr();
            assert_eq!(call(ptr::null_mut(), &mut json, ptr::null_mut()), 8);
            assert!(json.is_null());
            len = usize::MAX;
            assert_eq!(call(ptr::null_mut(), ptr::null_mut(), &mut len), 8);
            assert_eq!(len, 0);
        }
        let h = opened();
        for call in [
            openxcvr_unified_check_support_json,
            openxcvr_unified_get_value_json,
        ] {
            let mut json = ptr::NonNull::dangling().as_ptr();
            let mut len = usize::MAX;
            assert_eq!(call(h, -1, &mut json, &mut len), 8);
            assert!(CStr::from_ptr(json)
                .to_str()
                .unwrap()
                .contains("\"kind\":\"invalid_request\""));
            openxcvr_unified_string_free(json);
            json = ptr::NonNull::dangling().as_ptr();
            assert_eq!(call(h, 1, &mut json, ptr::null_mut()), 8);
            assert!(json.is_null());
            assert_eq!(call(h, 1, ptr::null_mut(), &mut len), 8);
            assert_eq!(len, 0);
        }
        let mut json = ptr::NonNull::dangling().as_ptr();
        let mut len = usize::MAX;
        assert_eq!(
            openxcvr_unified_error_to_json(ptr::null(), &mut json, &mut len),
            8
        );
        assert!(!json.is_null());
        openxcvr_unified_string_free(json);
        assert_eq!(
            openxcvr_unified_error_to_json(ptr::null(), &mut json, ptr::null_mut()),
            8
        );
        assert!(json.is_null());
        assert_eq!(
            openxcvr_unified_error_to_json(ptr::null(), ptr::null_mut(), &mut len),
            8
        );
        assert_eq!(len, 0);
        openxcvr_unified_close(h);
    }
}

struct Context {
    data: Vec<u8>,
    handle: *mut openxcvr_unified_xcvr,
    reentries: usize,
    fail: bool,
}
unsafe extern "C" fn read(
    ctx: *mut c_void,
    _: u8,
    _: u8,
    _: u8,
    offset: u8,
    buf: *mut u8,
    len: usize,
) -> i32 {
    let ctx = &mut *ctx.cast::<Context>();
    if ctx.fail {
        return -71;
    }
    if !ctx.handle.is_null() {
        let mut out = ptr::NonNull::dangling().as_ptr();
        let mut err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_read_identity(ctx.handle, &mut out, &mut err);
        assert!(out.is_null());
        error_status(status, err, 8);
        let mut standard = std::mem::zeroed();
        assert_eq!(openxcvr_unified_get_standard(ctx.handle, &mut standard), 8);
        openxcvr_unified_close(ctx.handle); // Must not free a busy handle.
        ctx.reentries += 1;
    }
    ptr::copy_nonoverlapping(ctx.data.as_ptr().add(offset as usize), buf, len);
    0
}
#[test]
fn truncated_prefixes_callback_failure_and_reentry() {
    unsafe {
        // A physically header-only object: forming &options would be out of bounds.
        let prefix = size_of::<usize>();
        let opts = (&prefix as *const usize).cast();
        let mut h = ptr::NonNull::dangling().as_ptr();
        let bytes = image();
        assert_eq!(
            openxcvr_unified_open_bytes(bytes.as_ptr(), bytes.len(), opts, &mut h, ptr::null_mut()),
            0
        );
        openxcvr_unified_close(h);
        let short = size_of::<usize>() - 1;
        assert!(options((&short as *const usize).cast()).is_err());
        let mut ctx = Context {
            data: image(),
            handle: ptr::null_mut(),
            reentries: 0,
            fail: false,
        };
        let mut t = openxcvr_unified_transport {
            size: size_of::<openxcvr_unified_transport>(),
            ctx: (&mut ctx as *mut Context).cast(),
            read: Some(read),
            write: None,
        };
        for size in [
            0,
            size_of::<usize>(),
            offset_of!(openxcvr_unified_transport, read),
            offset_of!(openxcvr_unified_transport, read) + size_of::<ReadCallback>() - 1,
        ] {
            t.size = size;
            h = ptr::NonNull::dangling().as_ptr();
            let mut err = ptr::NonNull::dangling().as_ptr();
            let status = openxcvr_unified_open_transport(&t, ptr::null(), &mut h, &mut err);
            assert!(h.is_null());
            error_status(status, err, 8);
        }
        // A physically truncated transport ending inside write is readable only
        // through complete fields. A poisoned trailing byte is never read.
        t.size = offset_of!(openxcvr_unified_transport, write) + 1;
        let mut prefix = vec![0u8; t.size];
        ptr::copy_nonoverlapping(
            (&t as *const openxcvr_unified_transport).cast(),
            prefix.as_mut_ptr(),
            t.size,
        );
        assert_eq!(
            openxcvr_unified_open_transport(
                prefix.as_ptr().cast(),
                ptr::null(),
                &mut h,
                ptr::null_mut()
            ),
            0
        );
        ctx.handle = h;
        let mut identity = ptr::null_mut();
        let mut err = ptr::NonNull::dangling().as_ptr();
        assert_eq!(
            openxcvr_unified_read_identity(h, &mut identity, &mut err),
            0
        );
        assert!(err.is_null());
        assert!(ctx.reentries > 0);
        openxcvr_unified_identity_free(identity);
        ctx.handle = ptr::null_mut();
        ctx.fail = true;
        identity = ptr::NonNull::dangling().as_ptr();
        err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_read_identity(h, &mut identity, &mut err);
        assert!(identity.is_null());
        assert!(CStr::from_ptr((*err).message.data)
            .to_str()
            .unwrap()
            .contains("-71"));
        error_status(status, err, 6);
        openxcvr_unified_close(h);
        err = ptr::NonNull::dangling().as_ptr();
        h = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_open_transport(&t, ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 6);
    }
}

#[test]
fn standard_json_owned_output_and_errors() {
    unsafe {
        let h = opened();
        let mut text = ptr::null_mut();
        let mut len = 0;
        assert_eq!(
            openxcvr_unified_get_standard_json(h, &mut text, &mut len),
            0
        );
        let expected = "{\"assumed\":false,\"decoded_revision\":\"10.2\",\"family\":\"sff-8472\",\"reported_revision\":3}";
        assert_eq!(CStr::from_ptr(text).to_str().unwrap(), expected);
        assert_eq!(len, expected.len());
        openxcvr_unified_string_free(text);
        assert_eq!(
            openxcvr_unified_get_standard_json(ptr::null(), &mut text, &mut len),
            8
        );
        assert!(CStr::from_ptr(text)
            .to_str()
            .unwrap()
            .contains("\"kind\":\"invalid_request\""));
        openxcvr_unified_string_free(text);
        assert_eq!(
            openxcvr_unified_get_standard_json(h, ptr::null_mut(), &mut len),
            8
        );
        assert_eq!(len, 0);
        text = ptr::NonNull::dangling().as_ptr();
        assert_eq!(
            openxcvr_unified_get_standard_json(h, &mut text, ptr::null_mut()),
            8
        );
        assert!(text.is_null());
        openxcvr_unified_close(h);
    }
}

#[test]
fn step_state_errors_are_diagnosable_and_do_not_consume() {
    unsafe {
        let mut s = ptr::null_mut();
        let mut err = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_begin_open(ptr::null(), &mut s, &mut err),
            0
        );
        let mut h = ptr::NonNull::dangling().as_ptr();
        let mut text = ptr::NonNull::dangling().as_ptr();
        let mut len = usize::MAX;
        let status = openxcvr_unified_finish_open(s, &mut h, &mut text, &mut len, &mut err);
        assert!(h.is_null() && text.is_null());
        assert_eq!(len, 0);
        error_status(status, err, 8);
        let mut r = openxcvr_unified_read_request {
            size: size_of::<openxcvr_unified_read_request>(),
            slave_addr: 0,
            page: 0,
            bank: 0,
            offset: 0,
            len: 0,
        };
        let mut done = true;
        assert_eq!(
            openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
            0
        );
        assert!(!done);
        assert_eq!(r.len, 2);
        for n in [1, 3] {
            error_status(
                openxcvr_unified_step_supply(s, [3, 0, 0].as_ptr(), n, &mut err),
                err,
                8,
            );
            assert_eq!(
                openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
                0
            );
            assert_eq!(r.len, 2);
        }
        error_status(
            openxcvr_unified_step_supply(s, ptr::null(), 2, &mut err),
            err,
            8,
        );
        error_status(
            openxcvr_unified_step_supply_failure(s, c"bad\xff".as_ptr(), &mut err),
            err,
            8,
        );
        assert_eq!(
            openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
            0
        );
        assert!(!done);
        assert_eq!(
            openxcvr_unified_step_supply_failure(s, ptr::null(), &mut err),
            0
        );
        let before = r;
        assert_eq!(
            openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
            0
        );
        assert!(done);
        assert_eq!(r.len, before.len);
        assert_eq!(r.slave_addr, before.slave_addr);
        error_status(
            openxcvr_unified_finish_json(s, &mut text, &mut len, &mut err),
            err,
            8,
        );
        assert!(text.is_null());
        assert_eq!(len, 0);
        let status = openxcvr_unified_finish_open(s, &mut h, &mut text, &mut len, &mut err);
        assert_eq!(status, 6);
        assert!(err.is_null() && h.is_null());
        assert!(CStr::from_ptr(text)
            .to_str()
            .unwrap()
            .contains("\"kind\":\"transport\""));
        openxcvr_unified_string_free(text);
        error_status(
            openxcvr_unified_finish_open(s, &mut h, &mut text, &mut len, &mut err),
            err,
            8,
        );
        assert!(h.is_null() && text.is_null());
        assert_eq!(len, 0);
        error_status(
            openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
            err,
            8,
        );
        assert!(!done);
        assert_eq!(r.len, 0);
        openxcvr_unified_step_free(s);
    }
}

#[test]
fn step_nulls_sizes_and_independence() {
    unsafe {
        let mut s = ptr::NonNull::dangling().as_ptr();
        let mut err = ptr::null_mut();
        for begin in [
            openxcvr_unified_begin_get_value,
            openxcvr_unified_begin_check_support,
            openxcvr_unified_begin_read_area,
        ] {
            error_status(begin(ptr::null(), 1, &mut s, &mut err), err, 8);
            assert!(s.is_null());
            let h = opened();
            error_status(begin(h, -1, &mut s, &mut err), err, 8);
            assert!(s.is_null());
            openxcvr_unified_close(h);
        }
        error_status(
            openxcvr_unified_begin_list_capabilities(ptr::null(), &mut s, &mut err),
            err,
            8,
        );
        assert!(s.is_null());
        error_status(
            openxcvr_unified_begin_open(ptr::null(), ptr::null_mut(), &mut err),
            err,
            8,
        );
        error_status(
            openxcvr_unified_step_supply_failure(ptr::null_mut(), ptr::null(), &mut err),
            err,
            8,
        );
        error_status(
            openxcvr_unified_step_supply(ptr::null_mut(), [0].as_ptr(), 1, &mut err),
            err,
            8,
        );
        let mut r = openxcvr_unified_read_request {
            size: 0,
            slave_addr: 0,
            page: 0,
            bank: 0,
            offset: 0,
            len: 0,
        };
        let mut done = true;
        assert_eq!(
            openxcvr_unified_begin_open(ptr::null(), &mut s, &mut err),
            0
        );
        error_status(
            openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
            err,
            8,
        );
        assert!(!done);
        r.size = size_of::<openxcvr_unified_read_request>();
        error_status(
            openxcvr_unified_step_next(s, &mut r, ptr::null_mut(), &mut err),
            err,
            8,
        );
        r.size = size_of::<openxcvr_unified_read_request>();
        error_status(
            openxcvr_unified_step_next(s, ptr::null_mut(), &mut done, &mut err),
            err,
            8,
        );
        assert_eq!(
            openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
            0
        );
        assert!(!done);
        openxcvr_unified_step_free(s);
        // A query owns the standard, not a handle borrow/pointer.
        let h = opened();
        assert_eq!(
            openxcvr_unified_begin_get_value(
                h,
                OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME,
                &mut s,
                &mut err
            ),
            0
        );
        openxcvr_unified_close(h);
        let image = image();
        loop {
            assert_eq!(
                openxcvr_unified_step_next(s, &mut r, &mut done, &mut err),
                0
            );
            if done {
                break;
            }
            assert_eq!(
                openxcvr_unified_step_supply(
                    s,
                    image.as_ptr().add(r.offset as usize),
                    r.len,
                    &mut err
                ),
                0
            );
        }
        let mut json = ptr::null_mut();
        let mut len = 0;
        error_status(
            openxcvr_unified_finish_json(s, ptr::null_mut(), &mut len, &mut err),
            err,
            8,
        );
        assert_eq!(
            openxcvr_unified_finish_json(s, &mut json, &mut len, &mut err),
            0
        );
        assert!(CStr::from_ptr(json)
            .to_str()
            .unwrap()
            .contains("FINISAR CORP."));
        openxcvr_unified_string_free(json);
        openxcvr_unified_step_free(s);
        openxcvr_unified_step_free(ptr::null_mut());
    }
}

#[test]
fn media_reads_known_sfp_connector_and_frees() {
    unsafe {
        let h = opened();
        let mut media = ptr::NonNull::dangling().as_ptr();
        let mut err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_read_media(ptr::null_mut(), &mut media, &mut err);
        assert!(media.is_null());
        error_status(status, err, OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        err = ptr::NonNull::dangling().as_ptr();
        error_status(
            openxcvr_unified_read_media(h, ptr::null_mut(), &mut err),
            err,
            OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST,
        );
        let mut len = usize::MAX;
        assert_eq!(
            openxcvr_unified_read_media_json(h, ptr::null_mut(), &mut len),
            OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST
        );
        assert_eq!(len, 0);
        media = ptr::null_mut();
        err = ptr::NonNull::dangling().as_ptr();
        assert_eq!(openxcvr_unified_read_media(h, &mut media, &mut err), 0);
        assert!(err.is_null());
        let value = &*media;
        assert_eq!(value.version, OPENXCVR_UNIFIED_MEDIA_VERSION);
        assert_eq!(value.size, size_of::<openxcvr_unified_media>());
        assert!(value.has_connector);
        assert_eq!(value.connector.value, OPENXCVR_UNIFIED_CONNECTOR_LC);
        let name = std::slice::from_raw_parts(
            value.connector.name.data.cast::<u8>(),
            value.connector.name.len,
        );
        assert_eq!(name, b"lc");
        assert_eq!(
            *value.connector.name.data.add(value.connector.name.len),
            0i8
        );
        let mut json = ptr::null_mut();
        len = 0;
        assert_eq!(openxcvr_unified_read_media_json(h, &mut json, &mut len), 0);
        let text = CStr::from_ptr(json).to_str().unwrap();
        assert_eq!(len, text.len());
        assert_eq!(
            text,
            "{\"area\":\"media\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"10.2\",\"family\":\"sff-8472\",\"reported_revision\":3},\"values\":{\"connector\":{\"name\":\"lc\",\"unified\":\"lc\"}}}"
        );
        openxcvr_unified_string_free(json);
        openxcvr_unified_media_free(media);
        openxcvr_unified_media_free(ptr::null_mut());
        openxcvr_unified_close(h);
    }
}

#[test]
fn synthetic_count_projects_onto_date_code_year() {
    // Not a date from a module and not an end-to-end read. This is the
    // production projection inside openxcvr_unified_read_identity: leaf()
    // then the generated identity.set. The C consumer test only checks the
    // public member's width; it does not observe this value.
    let count = 1u64 << 60;
    let mut owner = Owned::new(openxcvr_unified_identity::new());
    let concept = Concept::DateCodeYear;
    let projected = leaf(&mut owner, concept, Value::Count(count))
        .unwrap_or_else(|error| panic!("leaf(date_code.year, Count({count})): {error:?}"));
    let code = concept_code(concept.name()).expect("date_code.year has a concept code");
    owner
        .public
        .set(code, projected)
        .unwrap_or_else(|error| panic!("identity.set(date_code.year, Count({count})): {error:?}"));
    assert_eq!(
        (
            owner.public.has_date_code,
            owner.public.date_code.has_year,
            owner.public.date_code.has_month,
            owner.public.date_code.has_day,
            owner.public.date_code.year,
        ),
        (true, true, false, false, count),
        "repr(C) date_code.year after projecting synthetic Value::Count(1<<60) = 1152921504606846976"
    );
}

#[test]
fn media_projects_distinct_supported_and_additional_cable_reaches() {
    let mut input = image();
    input[2] = 0x21;
    input[3..=10].fill(0);
    input[8] = 4;
    input[14..19].copy_from_slice(&[0, 0, 0, 0, 17]);
    input[19] = 0x86;
    input[60..=61].copy_from_slice(&[1, 0]);
    input[94] = 9;
    input[63] = input[..63].iter().copied().fold(0, u8::wrapping_add);
    input[95] = input[64..95].iter().copied().fold(0, u8::wrapping_add);
    unsafe {
        let mut handle = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_open_bytes(
                input.as_ptr(),
                input.len(),
                ptr::null(),
                &mut handle,
                ptr::null_mut()
            ),
            0
        );
        let mut media = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_read_media(handle, &mut media, ptr::null_mut()),
            0
        );
        assert!((*media).has_reach);
        assert!(!(*media).reach.has_om3);
        assert!((*media).reach.has_cable_additional);
        assert_eq!((*media).reach.cable_additional, 60.0);
        assert!((*media).reach.has_cable_supported);
        assert_eq!((*media).reach.cable_supported, 17.0);
        assert!(!(*media).reach.has_cable_actual);
        openxcvr_unified_media_free(media);

        let (mut text, mut len) = (ptr::null_mut(), 0);
        assert_eq!(
            openxcvr_unified_read_media_json(handle, &mut text, &mut len),
            0
        );
        assert!(CStr::from_ptr(text)
            .to_str()
            .unwrap()
            .contains("\"reach\":{\"cable_additional\":60,\"cable_supported\":17}"));
        openxcvr_unified_string_free(text);
        openxcvr_unified_close(handle);
    }
}

#[test]
fn normalized_media_projects_owned_grouped_records_and_canonical_json() {
    // CMIS 5.4 paged; Page 01h advertises one bank. Each NAD ends with
    // its two groups, and the next host byte alone terminates the list.
    let nad = (1 + 0x1c) * 128;
    let mut input = vec![0; nad + 9];
    input[..3].copy_from_slice(&[0x19, 0x54, 0]);
    input[85..91].copy_from_slice(&[2, 0xbe, 0xbe, 0x84, 1, 0xff]);
    input[128 + 175] = 1;
    input[nad..].copy_from_slice(&[0x11, 0x1c, 0x84, 0, 0, 0, 0x12, 0, 0xff]);
    unsafe {
        let mut handle = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_open_bytes(
                input.as_ptr(),
                input.len(),
                ptr::null(),
                &mut handle,
                ptr::null_mut()
            ),
            0
        );
        let mut media = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_read_media(handle, &mut media, ptr::null_mut()),
            0
        );
        assert!((*media).has_applications);
        assert_eq!((*media).applications.count, 1);
        let app = &*(*media).applications.items;
        assert!(
            app.has_application_number
                && app.has_host_interface_group
                && app.has_media_interface_group
        );
        assert_eq!(
            (
                app.application_number,
                app.host_interface_group,
                app.media_interface_group
            ),
            (1, 1, 2)
        );
        assert_eq!(
            (app.host_interface_code, app.media_interface_code),
            (0x11, 0x1c)
        );
        assert!(app.host_interface_name.data.is_null() && app.media_interface_name.data.is_null());
        openxcvr_unified_media_free(media);

        let (mut text, mut len) = (ptr::null_mut(), 0);
        assert_eq!(
            openxcvr_unified_get_value_json(
                handle,
                concept_code("applications").unwrap(),
                &mut text,
                &mut len
            ),
            0
        );
        let json = CStr::from_ptr(text).to_str().unwrap();
        assert!(json.contains("\"application_number\":1,\"declaration_kind\":\"cmis_descriptor\""));
        assert!(json.contains("\"host_interface_group\":1,\"host_interface_namespace\":\"cmis_5_4_host_interface_uid\""));
        assert!(json.contains("\"media_interface_group\":2,\"media_interface_namespace\":\"cmis_5_4_media_interface_uid\""));
        assert!(!json.contains("_interface_name\":"));
        openxcvr_unified_string_free(text);
        openxcvr_unified_close(handle);
    }
}

#[test]
fn sff_media_projects_bitmap_and_enum_records_without_cmis_members() {
    let mut input = [0u8; 96];
    input[0] = 3;
    input[6] = 8; // Rev 12.4 Table 5-3: byte 6 bit 3 is 1000BASE-T.
    input[36] = 2;
    input[92] = 0x10; // External calibration excludes the A2h code.
    input[94] = 9;
    unsafe {
        let mut handle = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_open_bytes(
                input.as_ptr(),
                input.len(),
                ptr::null(),
                &mut handle,
                ptr::null_mut()
            ),
            0
        );
        let mut media = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_read_media(handle, &mut media, ptr::null_mut()),
            0
        );
        assert!((*media).has_applications);
        assert_eq!((*media).applications.count, 2);
        let records = core::slice::from_raw_parts((*media).applications.items, 2);
        assert!(records
            .iter()
            .all(|r| !r.has_host_interface_code && !r.has_media_lane_count));
        let [bitmap, code] = records else {
            unreachable!()
        };
        assert!(
            bitmap.has_compliance_byte && bitmap.has_compliance_bit && !bitmap.has_compliance_code
        );
        assert_eq!((bitmap.compliance_byte, bitmap.compliance_bit), (6, 3));
        assert!(code.has_compliance_code && !code.has_compliance_byte && !code.has_compliance_bit);
        assert_eq!(code.compliance_code, 2);
        let name = core::slice::from_raw_parts(
            code.compliance_name.data.cast::<u8>(),
            code.compliance_name.len,
        );
        assert_eq!(name, b"100GBASE-SR4 or 25GBASE-SR");
        openxcvr_unified_media_free(media);
        openxcvr_unified_close(handle);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn transport_read_uses_uninitialized_buffer_only_on_success() {
    use std::{ffi::CString, mem::MaybeUninit};
    unsafe {
        let path = std::env::temp_dir().join(format!(
            "openxcvr-unified-transport-read-{}-{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let contents: Vec<u8> = (0..512).map(|index| index as u8).collect();
        std::fs::write(&path, &contents).unwrap();
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let mut transport = ptr::null_mut();
        let mut err = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_open_eeprom_transport(
                c_path.as_ptr(),
                ptr::null(),
                &mut transport,
                &mut err
            ),
            0
        );
        assert!(err.is_null());
        // 0xAA is a sentinel, not a zeroed buffer: success must replace
        // every requested byte, and failure must replace none of them.
        let mut buffer = [MaybeUninit::new(0xAAu8); 4];
        let mut err = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_transport_read(
                transport,
                0xa0,
                0,
                0,
                10,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut err
            ),
            0
        );
        assert!(err.is_null());
        assert_eq!(buffer.map(|byte| byte.assume_init()), [10, 11, 12, 13]);
        // Truncating the file makes the underlying read fill only a
        // prefix before failing. The caller buffer must stay untouched.
        std::fs::write(&path, &contents[..12]).unwrap();
        let mut buffer = [MaybeUninit::new(0xAAu8); 4];
        let mut err = ptr::NonNull::dangling().as_ptr();
        let status = openxcvr_unified_transport_read(
            transport,
            0xa0,
            0,
            0,
            10,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut err,
        );
        assert_ne!(status, 0);
        assert!(!err.is_null());
        assert_eq!(buffer.map(|byte| byte.assume_init()), [0xAA; 4]);
        let mut detail = openxcvr_unified_transport_error {
            kind: -1,
            write_may_have_applied: true,
        };
        assert_eq!(openxcvr_unified_error_transport(err, &mut detail), 0);
        assert_eq!(
            (detail.kind, detail.write_may_have_applied),
            (OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_SHORT_TRANSFER, false)
        );
        openxcvr_unified_error_free(err);
        openxcvr_unified_transport_close(transport);
        let _ = std::fs::remove_file(&path);
    }
}

/// CMIS 5.3 memory as (page, offset) bytes. A CDB trigger answers with `cdb`.
#[derive(Clone)]
struct Cmis {
    bytes: std::collections::BTreeMap<(u8, u8), u8>,
    discards_writes: bool,
    cdb: Vec<u8>,
}
impl Cmis {
    fn new() -> Self {
        let mut module = Self {
            bytes: Default::default(),
            discards_writes: false,
            cdb: vec![1, 0, 0],
        };
        for (at, bytes) in [
            ((0, 0), &[0x19u8, 0x53, 0, 6][..]),
            ((0, 26), &[0x40]),
            ((0, 37), &[1]),
            ((1, 163), &[0x40, 0, 0]),
        ] {
            module.put(at, bytes);
        }
        module
    }
    fn put(&mut self, (page, offset): (u8, u8), bytes: &[u8]) {
        for (i, byte) in bytes.iter().enumerate() {
            self.bytes.insert((page, offset + i as u8), *byte);
        }
    }
    unsafe fn open(self) -> *mut openxcvr_unified_xcvr {
        own_handle(xcvr::open_transport(self, OpenOptions::default()).unwrap())
    }
    fn live(self) -> openxcvr_unified_live_transport {
        openxcvr_unified_live_transport(Box::new(self))
    }
}
impl Transport for Cmis {
    fn read(
        &mut self,
        _: u8,
        page: u8,
        _: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> std::result::Result<(), ModuleError> {
        for (i, byte) in buf.iter_mut().enumerate() {
            *byte = *self
                .bytes
                .get(&(page, offset + i as u8))
                .ok_or_else(|| ModuleError::Io("no answer".into()))?;
        }
        Ok(())
    }
    fn write(
        &mut self,
        _: u8,
        page: u8,
        _: u8,
        offset: u8,
        data: &[u8],
    ) -> std::result::Result<(), ModuleError> {
        if !self.discards_writes {
            self.put((page, offset), data);
        }
        if (page, offset) == (0x9f, 128) {
            let cdb = self.cdb.clone();
            self.put((0, 37), &cdb[..1]);
            self.put((0x9f, 134), &cdb[1..]);
        }
        Ok(())
    }
    fn probe(&mut self) -> std::result::Result<(), ModuleError> {
        Ok(())
    }
}

#[test]
fn a_control_plan_is_carried_out_on_a_live_transport() {
    unsafe {
        let h = Cmis::new().open();
        let mut plan = ptr::null_mut();
        let concept = concept_code("low_power_control").unwrap();
        assert_eq!(
            openxcvr_unified_plan_control(h, concept, 0, 1, &mut plan, ptr::null_mut()),
            0
        );
        let run = |live: *mut _, plan: *const _| {
            let mut outcome = -1;
            let mut err = ptr::null_mut();
            let status = openxcvr_unified_apply_control(live, plan, 0, &mut outcome, &mut err);
            openxcvr_unified_error_free(err);
            (status, outcome)
        };
        let mut live = Cmis::new().live();
        assert_eq!(
            run(&mut live, plan),
            (0, OPENXCVR_UNIFIED_CONTROL_OUTCOME_CONFIRMED)
        );
        let mut held = Cmis::new();
        held.discards_writes = true;
        assert_eq!(
            run(&mut held.live(), plan),
            (0, OPENXCVR_UNIFIED_CONTROL_OUTCOME_NOT_HELD)
        );
        let invalid = OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST;
        assert_eq!(run(&mut live, ptr::null()), (invalid, 0));
        assert_eq!(run(ptr::null_mut(), plan), (invalid, 0));
        openxcvr_unified_control_plan_free(plan);
        openxcvr_unified_close(h);
    }
}

#[test]
fn a_cdb_reply_is_owned_and_a_failure_status_is_a_reply() {
    unsafe {
        let h = Cmis::new().open();
        for (cdb, status, bytes) in [
            (vec![1, 2, !(7 + 9), 7, 9], 1, &[7u8, 9][..]),
            (vec![1, 0, 0], 1, &[]),
            (vec![0x45, 0, 0], 0x45, &[]),
        ] {
            let mut module = Cmis::new();
            module.cdb = cdb;
            let mut reply = ptr::null_mut();
            assert_eq!(
                openxcvr_unified_run_cdb(
                    &mut module.live(),
                    h,
                    0x0041,
                    ptr::null(),
                    0,
                    0,
                    &mut reply,
                    ptr::null_mut()
                ),
                0
            );
            assert_eq!((*reply).status, status);
            assert_eq!((*reply).bytes.len, bytes.len());
            assert_eq!((*reply).bytes.data.is_null(), bytes.is_empty());
            if !bytes.is_empty() {
                let got = slice::from_raw_parts((*reply).bytes.data, bytes.len());
                assert_eq!(got, bytes);
            }
            openxcvr_unified_cdb_reply_free(reply);
        }
        openxcvr_unified_close(h);
    }
}

#[test]
fn an_error_says_what_the_transport_reported() {
    unsafe fn detail(error: *mut openxcvr_unified_error) -> (i32, bool) {
        let mut out = openxcvr_unified_transport_error {
            kind: -1,
            write_may_have_applied: true,
        };
        assert_eq!(openxcvr_unified_error_transport(error, &mut out), 0);
        openxcvr_unified_error_free(error);
        (out.kind, out.write_may_have_applied)
    }
    unsafe {
        // The module stays busy, so whether the command ran is unknown.
        let h = Cmis::new().open();
        let mut module = Cmis::new();
        module.cdb = vec![0x81, 0, 0];
        let mut reply = ptr::NonNull::dangling().as_ptr();
        let mut err = ptr::null_mut();
        assert_eq!(
            openxcvr_unified_run_cdb(
                &mut module.live(),
                h,
                0x0041,
                ptr::null(),
                0,
                0,
                &mut reply,
                &mut err
            ),
            OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT
        );
        assert!(reply.is_null());
        assert_eq!(
            detail(err),
            (OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_TIMEOUT, true)
        );

        let mut procedure = ptr::null_mut();
        let mut err = ptr::null_mut();
        openxcvr_unified_begin_select_application(
            h,
            1,
            [1].as_ptr(),
            1,
            &mut procedure,
            ptr::null_mut(),
        );
        assert_ne!(
            openxcvr_unified_apply_select_application(ptr::null_mut(), procedure, &mut err),
            0
        );
        assert_eq!(
            detail(err),
            (OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_NONE, false)
        );
        openxcvr_unified_procedure_free(procedure);
        openxcvr_unified_close(h);
        assert_eq!(
            openxcvr_unified_error_transport(
                ptr::null(),
                &mut openxcvr_unified_transport_error {
                    kind: 0,
                    write_may_have_applied: false
                }
            ),
            OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_switch_module_is_named_by_cage_or_by_slot_and_module() {
    unsafe {
        let open = |device: &CStr, cage, slot, module| {
            let mut h = ptr::null_mut();
            let mut err = ptr::null_mut();
            let status = openxcvr_unified_open_mst(
                device.as_ptr(),
                cage,
                slot,
                module,
                ptr::null(),
                &mut h,
                &mut err,
            );
            assert!(h.is_null());
            let mut out = openxcvr_unified_transport_error {
                kind: -1,
                write_may_have_applied: true,
            };
            openxcvr_unified_error_transport(err, &mut out);
            openxcvr_unified_error_free(err);
            (status, out.kind)
        };
        let absent = c"/dev/mst/no_such_pciconf0";
        let invalid = (
            OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST,
            OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_NONE,
        );
        assert_eq!(open(absent, 1, 0, 1), invalid);
        assert_eq!(open(absent, 1, 1, 0), invalid);
        let gone = OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_DISCONNECTED;
        assert_eq!(open(absent, 1, 0, 0).1, gone);
        assert_eq!(open(absent, 0, 0, 0).1, gone);
        assert_eq!(
            open(c"/dev/mst/mt53120_pci_cr0", 1, 0, 0).1,
            OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_PERMISSION_DENIED
        );

        let mut switch = ptr::NonNull::dangling().as_ptr();
        assert_ne!(
            openxcvr_unified_read_mst_switch(absent.as_ptr(), &mut switch, ptr::null_mut()),
            0
        );
        assert!(switch.is_null());
        let mut live = ptr::NonNull::dangling().as_ptr();
        assert_eq!(
            openxcvr_unified_open_mst_transport(
                absent.as_ptr(),
                1,
                0,
                0,
                2,
                &mut live,
                ptr::null_mut()
            ),
            OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST
        );
        assert!(live.is_null());
    }
}
