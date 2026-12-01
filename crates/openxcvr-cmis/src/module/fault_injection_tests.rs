use super::tests::fixture_lower;
use super::*;

/// Transport wrapper that injects a failure into every Page 11h read,
/// passing everything else through to the deterministic image below.
struct Page11hFault<T> {
    inner: T,
}

impl<T: Transport> Transport for Page11hFault<T> {
    fn read(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        if page == 0x11 {
            return Err(ModuleError::Io("injected page 11h failure".into()));
        }
        self.inner.read(slave_addr, page, bank, offset, buf)
    }
    fn write(
        &mut self,
        slave_addr: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        self.inner.write(slave_addr, page, bank, offset, data)
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        self.inner.probe()
    }
}
impl<T: CmisTransport> CmisTransport for Page11hFault<T> {}

fn image_with_page11h(state_bytes: u8) -> Vec<u8> {
    // Lower (128) + Upper pages 00h..11h in BufTransport's flat layout.
    let mut image = vec![0u8; 128 + 0x12 * 128];
    image[..128].copy_from_slice(&fixture_lower("synthetic-cmis-3-0-qsfp-dd"));
    let page_11h = 128 + 0x11 * 128;
    image[page_11h..page_11h + 4].fill(state_bytes);
    image
}

/// Fault-injected Page 11h transport error: `lanes()` propagates the
/// error and manufactures no lanes (no zero-filled or fallback block).
#[test]
fn lanes_propagate_a_page11h_transport_error_without_manufacturing_lanes() {
    let image = image_with_page11h(0x43);
    let transport = Page11hFault {
        inner: openxcvr_core::transport::BufTransport::from_slice(&image),
    };
    let m = CmisModule::new(transport).expect("CMIS 3.0 detect");
    match m.lanes() {
        Err(ModuleError::Io(io)) => assert!(io.message().contains("page 11h"), "{io}"),
        other => panic!("expected propagated Page 11h Io error, got {other:?}"),
    }
    // flags() reads Page 11h too: same propagated refusal, never a
    // manufactured lane-flag tree.
    match m.flags() {
        Err(ModuleError::Io(io)) => assert!(io.message().contains("page 11h"), "{io}"),
        other => panic!("expected propagated Page 11h Io error, got {other:?}"),
    }
}

/// Truncated capture (short read): the module constructs (Lower is
/// present), but the Page 11h read runs past the end of the image and
/// `lanes()` propagates the short-read error — no zero-filled lanes.
#[test]
fn lanes_propagate_a_page11h_short_read_without_manufacturing_lanes() {
    // Lower + Page 01h only: page 0x11 lives beyond the image.
    let mut image = vec![0u8; 128 + 0x02 * 128];
    image[..128].copy_from_slice(&fixture_lower("synthetic-cmis-3-0-qsfp-dd"));
    let m = CmisModule::from_bytes(&image).expect("CMIS 3.0 detect");
    match m.lanes() {
        Err(ModuleError::Io(io)) => assert!(io.message().contains("short read"), "{io}"),
        other => panic!("expected propagated short-read error, got {other:?}"),
    }
}

/// Flat-memory module: `lanes()` reports Unsupported even when bank-0
/// Page 11h bytes are present in the capture — a flat module has no
/// banked upper pages, so no lanes are ever manufactured from them.
#[test]
fn flat_memory_lanes_report_unsupported_even_with_page11h_bytes_present() {
    let mut image = image_with_page11h(0x43);
    image[2] |= 0x80; // Flat_mem (Lower:2 bit 7)
    let m = CmisModule::from_bytes(&image).expect("CMIS 3.0 detect");
    assert!(matches!(m.lanes(), Err(ModuleError::Unsupported)));
    assert!(matches!(m.flags(), Err(ModuleError::Unsupported)));
    assert!(matches!(m.lane_count(), Err(ModuleError::Unsupported)));
}
