//! Typed and redacted errors through the unified handle's real paged transport.
use openxcvr::{
    classify, core::error::IoError, open_transport, ErrorKind, ModuleError, OpenOptions,
    TransportErrorDetail, Xcvr, XcvrError,
};
use openxcvr_transports::{
    bus::{Address7, I2cBus, Limits},
    paged::{Layout, Memory, Timing},
    Error as BusError, ErrorKind as BusKind, Result as BusResult,
};
use std::{
    cell::Cell,
    error::Error,
    rc::Rc,
    time::{Duration, Instant},
};

const RAW_DETAIL: &str = "private simulated adapter failure";
const LOWER: &[u8] = include_bytes!(
    "../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.lower.bin"
);
const UPPER: &[u8] = include_bytes!(
    "../../../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.page-00h.bin"
);

#[derive(Clone, Copy)]
enum Failure {
    Read(u8, BusKind),
    Select(BusKind),
}

struct Bus {
    failure: Rc<Cell<Option<Failure>>>,
    lower: &'static [u8],
}

impl I2cBus for Bus {
    fn limits(&self) -> Limits {
        Limits {
            write: 256,
            read: 128,
            prefix: 1,
        }
    }

    fn write(&mut self, address: Address7, bytes: &[u8], _: Instant) -> BusResult<()> {
        assert_eq!(address.get(), 0x50);
        assert_eq!(bytes, [126, 0, 0], "only CMIS page 0 select expected");
        if let Some(Failure::Select(kind)) = self.failure.get() {
            // Only Memory::select knows this is an uncertain write boundary.
            return Err(BusError::new(kind, RAW_DETAIL));
        }
        Ok(())
    }

    fn write_read(
        &mut self,
        address: Address7,
        prefix: &[u8],
        out: &mut [u8],
        _: Instant,
    ) -> BusResult<()> {
        assert_eq!(address.get(), 0x50);
        let &[offset] = prefix else {
            panic!("expected one offset byte");
        };
        if let Some(Failure::Read(at, kind)) = self.failure.get() {
            if at == offset {
                return Err(BusError::new(kind, RAW_DETAIL));
            }
        }
        let (window, start) = if offset < 128 {
            (self.lower, usize::from(offset))
        } else {
            assert!(!matches!(self.failure.get(), Some(Failure::Select(_))));
            (UPPER, usize::from(offset - 128))
        };
        out.copy_from_slice(&window[start..start + out.len()]);
        Ok(())
    }
}

fn open(failure: Rc<Cell<Option<Failure>>>) -> Result<Xcvr, XcvrError> {
    open_with_layout(failure, Layout::Cmis { flat: false }, LOWER)
}

fn open_with_layout(
    failure: Rc<Cell<Option<Failure>>>,
    layout: Layout,
    lower: &'static [u8],
) -> Result<Xcvr, XcvrError> {
    let memory = Memory::new(
        Bus { failure, lower },
        layout,
        Timing {
            write_block: 1,
            write_settle: Duration::ZERO,
            select_settle: Duration::ZERO,
            timeout: Duration::from_secs(1),
        },
    )
    .unwrap();
    open_transport(memory, OpenOptions::default())
}

fn assert_source(error: &XcvrError, kind: BusKind, uncertain: bool) -> &BusError {
    assert_eq!(error.kind(), ErrorKind::Transport);
    let detail: &TransportErrorDetail = error.transport_detail().expect("typed transport detail");
    assert_eq!(detail.kind, kind);
    assert_eq!(detail.write_may_have_applied, uncertain);
    let source = error
        .source()
        .and_then(|source| source.downcast_ref::<BusError>())
        .expect("the typed bus error is the source");
    assert_eq!(source.kind, kind);
    assert_eq!(source.write_may_have_applied, uncertain);
    assert_eq!(classify::transport_failure(error), Some(source));
    assert_eq!(classify::is_timeout(error), kind == BusKind::Timeout);
    assert_eq!(
        classify::is_retryable(error),
        !uncertain && matches!(kind, BusKind::Busy | BusKind::Timeout | BusKind::Nack)
    );
    let clone = error.clone();
    assert_eq!(&clone, error);
    source
}

fn assert_redacted(error: &XcvrError) {
    let mut source: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(cause) = source {
        assert!(!cause.to_string().contains(RAW_DETAIL));
        assert!(!format!("{cause:?}").contains(RAW_DETAIL));
        source = cause.source();
    }
}

fn assert_family_revision_timeout(layout: Layout, lower: &'static [u8], revision_read: u8) {
    let failure = Rc::new(Cell::new(None));
    let mut handle = open_with_layout(Rc::clone(&failure), layout, lower).unwrap();
    assert!(handle.family().is_ok());
    failure.set(Some(Failure::Read(revision_read, BusKind::Timeout)));
    let error = handle.family().expect_err("native revision read fails");
    assert_eq!(error.subject(), Some("family"));
    assert_source(&error, BusKind::Timeout, false);
    assert_redacted(&error);
}

#[test]
fn family_sff8636_detection_preserves_redacted_timeout() {
    let lower = include_bytes!(
        "../../../../tests/fixtures/sff-8636/finisar-ftlc9551repm-100g-sr4.lower.bin"
    );
    // The native adapter reads the identifier and revision together from byte 0.
    assert_family_revision_timeout(Layout::Sff8636 { flat: false }, lower, 0);
}

#[test]
fn family_sff8472_detection_preserves_redacted_timeout() {
    let a0 =
        include_bytes!("../../../../tests/fixtures/sff-8472/finisar-ftlx8571d3bcl-mup0wb0.a0h.bin");
    assert_family_revision_timeout(
        Layout::Sff8472 {
            paged_diagnostics: false,
        },
        a0,
        94,
    );
}

#[cfg(target_os = "linux")]
#[test]
fn open_eeprom_source_preserves_typed_layout_rejection() {
    // A lower-memory fixture is not a full kernel EEPROM image. The real
    // EepromFile constructor rejects its length before doing any device I/O.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved.lower.bin");
    let error = openxcvr::open_eeprom(&path, OpenOptions::default())
        .err()
        .expect("unsupported EEPROM file length");
    assert_eq!(error.subject(), path.to_str());
    assert!(assert_source(&error, BusKind::Invalid, false)
        .detail
        .contains("unexpected eeprom file length"));
}

#[test]
fn open_and_handle_preserve_bus_read_failures() {
    for kind in [
        BusKind::Busy,
        BusKind::Timeout,
        BusKind::Nack,
        BusKind::PermissionDenied,
        BusKind::Disconnected,
    ] {
        let failure = Rc::new(Cell::new(Some(Failure::Read(0, kind))));
        let error = open(Rc::clone(&failure))
            .err()
            .expect("identifier read fails");
        assert_eq!(assert_source(&error, kind, false).detail, RAW_DETAIL);

        failure.set(None);
        let mut handle = open(Rc::clone(&failure)).unwrap();
        failure.set(Some(Failure::Read(129, kind)));
        let error = handle.identity().unwrap_err();
        assert_eq!(assert_source(&error, kind, false).detail, RAW_DETAIL);
    }
}

#[test]
fn selector_failure_preserves_uncertain_write() {
    let failure = Rc::new(Cell::new(None));
    let mut handle = open(Rc::clone(&failure)).unwrap();
    failure.set(Some(Failure::Select(BusKind::Timeout)));
    let error = handle.identity().unwrap_err();
    assert_eq!(
        assert_source(&error, BusKind::Timeout, true).detail,
        RAW_DETAIL
    );
}

#[test]
fn redacted_read_preserves_uncertain_page_select() {
    let failure = Rc::new(Cell::new(None));
    let mut handle = open(Rc::clone(&failure)).unwrap();
    failure.set(Some(Failure::Select(BusKind::Timeout)));
    let error = handle.field("vendor_name", None).unwrap_err();
    assert_source(&error, BusKind::Timeout, true);
    assert_redacted(&error);
}

#[test]
fn redacted_clearing_failure_preserves_kind_without_raw_messages() {
    let failure = Rc::new(Cell::new(None));
    let mut handle = open(Rc::clone(&failure)).unwrap();
    failure.set(Some(Failure::Read(8, BusKind::Busy)));
    let error = handle
        .field_clearing("module_state_changed_flag", None)
        .unwrap_err();
    assert_eq!(error.subject(), Some("module_state_changed_flag"));
    assert!(error.message().contains("may have caused: clear_on_read"));
    assert!(error
        .message()
        .contains("caller transport did not supply the requested read"));
    assert_source(&error, BusKind::Busy, false);
    assert_redacted(&error);
}

#[test]
fn classify_still_accepts_module_errors_and_does_not_guess() {
    let transport_failure: fn(&ModuleError) -> Option<&BusError> = classify::transport_failure;
    let known = ModuleError::Io(IoError::with_source(
        "adapter context",
        BusError::new(BusKind::Timeout, RAW_DETAIL),
    ));
    assert_eq!(transport_failure(&known).unwrap().kind, BusKind::Timeout);
    assert!(classify::is_timeout(&known));
    assert!([known].iter().any(classify::is_retryable));
    assert!(transport_failure(&ModuleError::Io("opaque adapter".into())).is_none());

    let opaque = XcvrError::new(ErrorKind::Transport, None, "opaque adapter");
    assert!(opaque.transport_detail().is_none());
    assert!(opaque.source().is_none());
    assert!(classify::transport_failure(&opaque).is_none());
    assert!(!classify::is_timeout(&opaque));
    assert!(!classify::is_retryable(&opaque));
}
