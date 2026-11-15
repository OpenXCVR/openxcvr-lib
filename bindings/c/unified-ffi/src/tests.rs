use super::*;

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
fn null_required_pointers_and_failure_initialization() {
    unsafe {
        let mut h = ptr::dangling_mut();
        let mut err = ptr::dangling_mut();
        let status = openxcvr_unified_open_path(ptr::null(), ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 8);
        h = ptr::dangling_mut();
        err = ptr::dangling_mut();
        let status = openxcvr_unified_open_bytes(ptr::null(), 0, ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 8);
        h = ptr::dangling_mut();
        err = ptr::dangling_mut();
        let status = openxcvr_unified_open_transport(ptr::null(), ptr::null(), &mut h, &mut err);
        assert!(h.is_null());
        error_status(status, err, 8);
        err = ptr::dangling_mut();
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
        let mut identity = ptr::dangling_mut();
        err = ptr::dangling_mut();
        let status = openxcvr_unified_read_identity(ptr::null_mut(), &mut identity, &mut err);
        assert!(identity.is_null());
        error_status(status, err, 8);
        let mut caps = ptr::dangling_mut();
        err = ptr::dangling_mut();
        let status = openxcvr_unified_list_capabilities(ptr::null_mut(), &mut caps, &mut err);
        assert!(caps.is_null());
        error_status(status, err, 8);
        let mut cap = openxcvr_unified_capability {
            concept: -1,
            supported: true,
            reason: -1,
        };
        err = ptr::dangling_mut();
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
        err = ptr::dangling_mut();
        error_status(
            openxcvr_unified_read_identity(h, ptr::null_mut(), &mut err),
            err,
            8,
        );
        err = ptr::dangling_mut();
        error_status(
            openxcvr_unified_list_capabilities(h, ptr::null_mut(), &mut err),
            err,
            8,
        );
        err = ptr::dangling_mut();
        error_status(
            openxcvr_unified_check_support(h, 1, ptr::null_mut(), &mut err),
            err,
            8,
        );
        err = ptr::dangling_mut();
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
        let mut out: *mut u8 = ptr::dangling_mut();
        let mut error = ptr::dangling_mut();
        assert_eq!(typed(&mut out, &mut error, || panic!("test panic")), 5);
        assert!(out.is_null());
        assert_eq!(
            CStr::from_ptr((*error).message.data).to_str().unwrap(),
            "internal error"
        );
        error_status(5, error, 5);
        let mut json = ptr::dangling_mut();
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
            let mut json = ptr::dangling_mut();
            let mut len = usize::MAX;
            assert_eq!(call(ptr::null_mut(), &mut json, &mut len), 8);
            assert!(CStr::from_ptr(json)
                .to_str()
                .unwrap()
                .contains("\"kind\":\"invalid_request\""));
            assert_eq!(CStr::from_ptr(json).to_bytes().len(), len);
            openxcvr_unified_string_free(json);
            json = ptr::dangling_mut();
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
            let mut json = ptr::dangling_mut();
            let mut len = usize::MAX;
            assert_eq!(call(h, -1, &mut json, &mut len), 8);
            assert!(CStr::from_ptr(json)
                .to_str()
                .unwrap()
                .contains("\"kind\":\"invalid_request\""));
            openxcvr_unified_string_free(json);
            json = ptr::dangling_mut();
            assert_eq!(call(h, 1, &mut json, ptr::null_mut()), 8);
            assert!(json.is_null());
            assert_eq!(call(h, 1, ptr::null_mut(), &mut len), 8);
            assert_eq!(len, 0);
        }
        let mut json = ptr::dangling_mut();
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
        let mut out = ptr::dangling_mut();
        let mut err = ptr::dangling_mut();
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
        let mut h = ptr::dangling_mut();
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
            h = ptr::dangling_mut();
            let mut err = ptr::dangling_mut();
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
        let mut err = ptr::dangling_mut();
        assert_eq!(
            openxcvr_unified_read_identity(h, &mut identity, &mut err),
            0
        );
        assert!(err.is_null());
        assert!(ctx.reentries > 0);
        openxcvr_unified_identity_free(identity);
        ctx.handle = ptr::null_mut();
        ctx.fail = true;
        identity = ptr::dangling_mut();
        err = ptr::dangling_mut();
        let status = openxcvr_unified_read_identity(h, &mut identity, &mut err);
        assert!(identity.is_null());
        assert!(CStr::from_ptr((*err).message.data)
            .to_str()
            .unwrap()
            .contains("-71"));
        error_status(status, err, 6);
        openxcvr_unified_close(h);
        err = ptr::dangling_mut();
        h = ptr::dangling_mut();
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
        text = ptr::dangling_mut();
        assert_eq!(
            openxcvr_unified_get_standard_json(h, &mut text, ptr::null_mut()),
            8
        );
        assert!(text.is_null());
        openxcvr_unified_close(h);
    }
}
