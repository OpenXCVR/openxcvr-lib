//! Own a procedure independently of its originating handle. Only the caller
//! executes transport actions; the Rust steppers interpret the reports.
use super::*;
use std::time::Duration;
use xcvr::{
    json::procedure, ApplicationSelectStepper, DiagnosticsStepper, FirmwareUpdateStepper,
    StepAction, StepOutcome,
};

pub struct openxcvr_unified_procedure(pub(super) Procedure);

pub(super) enum Procedure {
    Firmware(FirmwareUpdateStepper),
    Application(ApplicationSelectStepper),
    Diagnostics(DiagnosticsStepper),
}

fn own(value: Procedure) -> *mut openxcvr_unified_procedure {
    Box::into_raw(Box::new(openxcvr_unified_procedure(value)))
}

// All three begin functions consume their inputs during planning; no slice or
// handle is retained by the resulting owner.
pub(super) unsafe fn span<'a, T>(data: *const T, len: usize) -> Result<&'a [T]> {
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() || len > isize::MAX as usize / size_of::<T>() {
        return Err(invalid("NULL input or length exceeds pointer range"));
    }
    Ok(slice::from_raw_parts(data, len))
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_firmware_update(
    p: *const openxcvr_unified_xcvr,
    image: *const u8,
    len: usize,
    out: *mut *mut openxcvr_unified_procedure,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            Ok(own(Procedure::Firmware(
                h.plan_firmware_update(span(image, len)?)?,
            )))
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_select_application(
    p: *const openxcvr_unified_xcvr,
    application: u8,
    lanes: *const u16,
    count: usize,
    out: *mut *mut openxcvr_unified_procedure,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            Ok(own(Procedure::Application(h.plan_select_application(
                application,
                span(lanes, count)?,
            )?)))
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_begin_diagnostics(
    p: *const openxcvr_unified_xcvr,
    lanes: *const u16,
    count: usize,
    out: *mut *mut openxcvr_unified_procedure,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    typed(out, err, || {
        handle(p, |h| {
            Ok(own(Procedure::Diagnostics(
                h.plan_diagnostics(span(lanes, count)?)?,
            )))
        })
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_procedure_next_json(
    p: *const openxcvr_unified_procedure,
    out: *mut *mut c_char,
    len: *mut usize,
) -> i32 {
    json_output(out, len, || {
        match &p.as_ref().ok_or_else(|| invalid("NULL procedure"))?.0 {
            Procedure::Firmware(step) => procedure::firmware_update(step),
            Procedure::Application(step) => procedure::select_application(step),
            Procedure::Diagnostics(step) => procedure::diagnostics(step),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_procedure_report(
    p: *mut openxcvr_unified_procedure,
    kind: openxcvr_unified_procedure_report_kind,
    data: *const u8,
    len: usize,
    elapsed_ns: u64,
    err: *mut *mut openxcvr_unified_error,
) -> i32 {
    step_call(err, || {
        let step = p.as_mut().ok_or_else(|| invalid("NULL procedure"))?;
        let outcome = || {
            Ok(match kind {
                OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_WRITTEN if len == 0 => StepOutcome::Written,
                OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_READ => {
                    StepOutcome::Read(span(data, len)?.into())
                }
                OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_WAITED if len == 0 => StepOutcome::Waited,
                OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_FAILED => StepOutcome::Failed(
                    std::str::from_utf8(span(data, len)?)
                        .map_err(|_| invalid("Failure message is not UTF-8"))?
                        .into(),
                ),
                _ => return Err(invalid("Invalid procedure report kind or payload")),
            })
        };
        macro_rules! advance {
            ($step:expr) => {{
                if matches!(
                    $step.next_action(),
                    StepAction::Finished { .. } | StepAction::Failure { .. }
                ) {
                    return Err(invalid("Procedure is already terminal"));
                }
                $step.advance(outcome()?, Duration::from_nanos(elapsed_ns));
            }};
        }
        match &mut step.0 {
            Procedure::Firmware(step) => advance!(step),
            Procedure::Application(step) => advance!(step),
            Procedure::Diagnostics(step) => advance!(step),
        }
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn openxcvr_unified_procedure_free(p: *mut openxcvr_unified_procedure) {
    swallow(|| {
        if !p.is_null() {
            drop(Box::from_raw(p));
        }
    });
}
