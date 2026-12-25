//! Modules behind a switch ASIC, and plans carried out on a live transport.
use super::*;
use openxcvr::TransportErrorKind;
use std::time::Duration;

pub(super) fn transport_error_kind(kind: TransportErrorKind) -> i32 {
    match kind {
        TransportErrorKind::Invalid => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_INVALID,
        TransportErrorKind::Unsupported => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_UNSUPPORTED,
        TransportErrorKind::Busy => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_BUSY,
        TransportErrorKind::PermissionDenied => {
            OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_PERMISSION_DENIED
        }
        TransportErrorKind::Disconnected => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_DISCONNECTED,
        TransportErrorKind::Timeout => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_TIMEOUT,
        TransportErrorKind::Nack => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_NACK,
        TransportErrorKind::Protocol => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_PROTOCOL,
        TransportErrorKind::ShortTransfer => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_SHORT_TRANSFER,
        _ => OPENXCVR_UNIFIED_TRANSPORT_ERROR_KIND_IO,
    }
}

#[cfg(target_os = "linux")]
mod mst {
    use super::*;
    use std::path::Path;
    use xcvr::MstTarget;

    #[repr(C)]
    struct OwnedSwitch {
        owned: Owned<openxcvr_unified_mst_switch>,
        cages: Box<[openxcvr_unified_mst_cage]>,
        error_texts: Box<[openxcvr_unified_text]>,
    }

    unsafe fn device<'a>(path: *const c_char) -> Result<Option<&'a Path>> {
        if path.is_null() {
            return Ok(None);
        }
        path_arg(path).map(|path| Some(Path::new(path)))
    }

    fn target(cage: u16, slot: u8, module: u8) -> Result<MstTarget> {
        match (cage, slot, module) {
            (0, slot, module) => Ok(MstTarget::Module { slot, module }),
            (cage, 0, 0) => Ok(MstTarget::Cage(cage)),
            _ => Err(invalid("give either a cage or a slot and module")),
        }
    }

    pub(super) unsafe fn read(path: *const c_char) -> Result<*mut openxcvr_unified_mst_switch> {
        let switch = xcvr::read_mst_switch(device(path)?)?;
        let cages: Box<[_]> = switch
            .cages
            .iter()
            .map(|cage| openxcvr_unified_mst_cage {
                cage: cage.cage,
                slot: cage.slot,
                module: cage.module,
                present: cage.present(),
                oper_status: cage.oper_status,
                error_type: cage.error_type,
            })
            .collect();
        let absent = openxcvr_unified_text {
            data: ptr::null(),
            len: 0,
        };
        let mut owned = Owned::new(openxcvr_unified_mst_switch {
            size: size_of::<openxcvr_unified_mst_switch>(),
            version: OPENXCVR_UNIFIED_MST_SWITCH_VERSION,
            device: absent,
            chip: absent,
            firmware: absent,
            psid: absent,
            cages: cages.as_ptr(),
            cage_count: cages.len(),
            error_texts: ptr::null(),
        });
        owned.public.device = owned.text(&switch.device.to_string_lossy());
        owned.public.chip = owned.text(switch.chip);
        owned.public.firmware = owned.text(&switch.firmware);
        owned.public.psid = owned.text(&switch.psid);
        let error_texts: Box<[_]> = switch
            .cages
            .iter()
            .map(|cage| match &cage.error_text {
                Some(text) => owned.text(text),
                None => absent,
            })
            .collect();
        owned.public.error_texts = error_texts.as_ptr();
        Ok(Box::into_raw(Box::new(OwnedSwitch {
            owned,
            cages,
            error_texts,
        }))
        .cast())
    }

    pub(super) unsafe fn free(p: *mut openxcvr_unified_mst_switch) {
        drop(Box::from_raw(p.cast::<OwnedSwitch>()));
    }

    pub(super) unsafe fn open(
        path: *const c_char,
        cage: u16,
        slot: u8,
        module: u8,
        opts: OpenOptions,
    ) -> Result<Xcvr> {
        xcvr::open_mst(device(path)?, target(cage, slot, module)?, opts)
    }

    pub(super) unsafe fn open_transport(
        path: *const c_char,
        cage: u16,
        slot: u8,
        module: u8,
        writable: bool,
    ) -> Result<Box<dyn Transport>> {
        let target = target(cage, slot, module)?;
        Ok(Box::new(xcvr::open_mst_transport(
            device(path)?,
            target,
            writable,
        )?))
    }
}

#[cfg(not(target_os = "linux"))]
mod mst {
    use super::*;

    fn unsupported<T>() -> Result<T> {
        Err(XcvrError::new(
            ErrorKind::Unsupported,
            Some("mst".into()),
            "Switch ASIC access is Linux-only.",
        ))
    }
    pub(super) unsafe fn read(_: *const c_char) -> Result<*mut openxcvr_unified_mst_switch> {
        unsupported()
    }
    /// Nothing here hands out a switch, so there is nothing to free.
    pub(super) unsafe fn free(_: *mut openxcvr_unified_mst_switch) {}
    pub(super) unsafe fn open(
        _: *const c_char,
        _: u16,
        _: u8,
        _: u8,
        _: OpenOptions,
    ) -> Result<Xcvr> {
        unsupported()
    }
    pub(super) unsafe fn open_transport(
        _: *const c_char,
        _: u16,
        _: u8,
        _: u8,
        _: bool,
    ) -> Result<Box<dyn Transport>> {
        unsupported()
    }
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_read_mst_switch(
    device: *const c_char,
    out: *mut *mut openxcvr_unified_mst_switch,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || mst::read(device))
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_mst_switch_free(p: *mut openxcvr_unified_mst_switch) {
    swallow(|| {
        if !p.is_null() {
            mst::free(p);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_open_mst(
    device: *const c_char,
    cage: u16,
    slot: u8,
    module: u8,
    opts: *const openxcvr_unified_options,
    out: *mut *mut openxcvr_unified_xcvr,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        mst::open(device, cage, slot, module, options(opts)?).map(own_handle)
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_open_mst_transport(
    device: *const c_char,
    cage: u16,
    slot: u8,
    module: u8,
    writable: u8,
    out: *mut *mut openxcvr_unified_live_transport,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        let writable = controls::parse_control_bool(writable)?;
        let transport = mst::open_transport(device, cage, slot, module, writable)?;
        Ok(Box::into_raw(Box::new(openxcvr_unified_live_transport(
            transport,
        ))))
    })
}

unsafe fn live<'a>(p: *mut openxcvr_unified_live_transport) -> Result<&'a mut dyn Transport> {
    let transport = p.as_mut().ok_or_else(|| invalid("NULL live transport"))?;
    Ok(transport.0.as_mut())
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_apply_control(
    p: *mut openxcvr_unified_live_transport,
    plan: *const openxcvr_unified_control_plan,
    timeout_ms: u32,
    out: *mut openxcvr_unified_control_outcome,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        // Checked before the write, which cannot be taken back.
        let plan = plan.as_ref().ok_or_else(|| invalid("NULL control plan"))?;
        let timeout = Duration::from_millis(timeout_ms.into());
        match xcvr::apply_control(live(p)?, &plan.value, timeout)? {
            xcvr::ControlOutcome::Confirmed => Ok(OPENXCVR_UNIFIED_CONTROL_OUTCOME_CONFIRMED),
            xcvr::ControlOutcome::Unchanged => Ok(OPENXCVR_UNIFIED_CONTROL_OUTCOME_UNCHANGED),
            xcvr::ControlOutcome::NotHeld => Ok(OPENXCVR_UNIFIED_CONTROL_OUTCOME_NOT_HELD),
            _ => Err(internal()),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_apply_select_application(
    p: *mut openxcvr_unified_live_transport,
    procedure: *mut openxcvr_unified_procedure,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(&mut (), err, || {
        match &mut procedure
            .as_mut()
            .ok_or_else(|| invalid("NULL procedure"))?
            .0
        {
            Procedure::Application(plan) => xcvr::apply_application_select(live(p)?, plan),
            _ => Err(invalid("Not an application selection.")),
        }
    })
}

#[repr(C)]
struct OwnedCdbReply {
    public: openxcvr_unified_cdb_reply,
    bytes: Box<[u8]>,
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_run_cdb(
    p: *mut openxcvr_unified_live_transport,
    handle_ptr: *const openxcvr_unified_xcvr,
    opcode: u16,
    payload: *const u8,
    len: usize,
    timeout_ms: u32,
    out: *mut *mut openxcvr_unified_cdb_reply,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        let standard = handle(handle_ptr, |h| Ok(h.standard()))?;
        let timeout = Duration::from_millis(timeout_ms.into());
        let payload = procedures::span(payload, len)?;
        let reply = xcvr::run_cdb(live(p)?, standard, opcode, payload, timeout)?;
        let bytes = reply.bytes.into_boxed_slice();
        Ok(Box::into_raw(Box::new(OwnedCdbReply {
            public: openxcvr_unified_cdb_reply {
                size: size_of::<openxcvr_unified_cdb_reply>(),
                version: OPENXCVR_UNIFIED_CDB_REPLY_VERSION,
                status: reply.status,
                bytes: openxcvr_unified_bytes {
                    data: if bytes.is_empty() {
                        ptr::null()
                    } else {
                        bytes.as_ptr()
                    },
                    len: bytes.len(),
                },
            },
            bytes,
        }))
        .cast())
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_cdb_reply_free(p: *mut openxcvr_unified_cdb_reply) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p.cast::<OwnedCdbReply>()));
        }
    });
}
