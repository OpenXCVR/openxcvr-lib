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

#[test]
fn lanes_avoids_unreturned_page11h_cor_flag_bytes() {
    use std::rc::Rc;
    struct RecordingTransport {
        inner: openxcvr_core::transport::BufTransport,
        page11_reads: Rc<RefCell<Vec<(u8, usize)>>>,
    }
    impl Transport for RecordingTransport {
        fn read(
            &mut self,
            slave_addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            buf: &mut [u8],
        ) -> Result<(), ModuleError> {
            if page == 0x11 {
                self.page11_reads.borrow_mut().push((offset, buf.len()));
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
    impl CmisTransport for RecordingTransport {}

    let image = image_with_page11h(0x43);
    let page11_reads = Rc::new(RefCell::new(Vec::new()));
    let t = RecordingTransport {
        inner: openxcvr_core::transport::BufTransport::from_slice(&image),
        page11_reads: Rc::clone(&page11_reads),
    };
    let m = CmisModule::new(t).expect("CMIS 3.0 detect");
    let _ = m.lanes().expect("lanes");
    assert!(!page11_reads.borrow().is_empty());
    for &(offset, len) in page11_reads.borrow().iter() {
        for byte in offset as usize..(offset as usize + len) {
            assert!(
                byte != 134 && !(139..=146).contains(&byte) && !(149..=152).contains(&byte),
                "lanes() touched unreturned Page 11h CoR flag byte {byte} (read {offset}..+{len})"
            );
        }
    }
}

#[test]
fn page11h_lane_and_flag_projections_are_invariant_to_unread_gap_bytes() {
    let revs = [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
        Rev::CMIS_5_4,
    ];
    let payload: [u8; 128] = std::array::from_fn(|i| ((i as u8).wrapping_mul(37)) ^ 0x5A);
    let fill_with_poison = |spans: &[(u8, usize)], poison: u8| {
        let mut buf = [poison; 128];
        for &(offset, len) in spans {
            let start = usize::from(offset - 128);
            buf[start..start + len].copy_from_slice(&payload[start..start + len]);
        }
        buf
    };
    for rev in revs {
        let decode_lanes = page11_lane_decoder(rev).expect("lane decoder");
        assert_eq!(
            decode_lanes(&fill_with_poison(PAGE11_LANE_SPANS, 0x00)),
            decode_lanes(&fill_with_poison(PAGE11_LANE_SPANS, 0xFF)),
            "Page11LaneFields read an unread gap byte at {rev:?}"
        );
        let decode_flags = page11_flag_decoder(rev).expect("flag decoder");
        assert_eq!(
            decode_flags(&fill_with_poison(PAGE11_FLAG_SPANS, 0x00)),
            decode_flags(&fill_with_poison(PAGE11_FLAG_SPANS, 0xFF)),
            "Page11FlagFields read an unread gap byte at {rev:?}"
        );
    }
}

#[test]
fn page11h_spans_match_catalog_offsets_across_all_cmis_revisions() {
    use crate::generated::catalog::CATALOG;
    use openxcvr_core::field_catalog::row_in_window;
    use std::collections::BTreeSet;

    const LANE_FIELDS: &[&str] = &[
        "dp_state_host_lane",
        "los_flag_tx",
        "cdr_lol_flag_tx",
        "adaptive_input_eq_fail_flag_tx",
        "cdr_lol_flag_rx",
        "optical_power_tx",
        "optical_power_rx",
        "laser_bias_tx",
        "failure_flag_tx",
        "los_flag_rx",
    ];
    const FLAG_FIELDS: &[&str] = &[
        "optical_power_high_alarm_flag_tx",
        "optical_power_low_alarm_flag_tx",
        "optical_power_high_warning_flag_tx",
        "optical_power_low_warning_flag_tx",
        "optical_power_high_alarm_flag_rx",
        "optical_power_low_alarm_flag_rx",
        "optical_power_high_warning_flag_rx",
        "optical_power_low_warning_flag_rx",
        "laser_bias_high_alarm_flag_tx",
        "laser_bias_low_alarm_flag_tx",
        "laser_bias_high_warning_flag_tx",
        "laser_bias_low_warning_flag_tx",
    ];

    let span_bytes = |spans: &[(u8, usize)]| -> BTreeSet<u16> {
        spans
            .iter()
            .flat_map(|&(off, len)| u16::from(off)..u16::from(off) + len as u16)
            .collect()
    };
    let lane_span_set = span_bytes(PAGE11_LANE_SPANS);
    let flag_span_set = span_bytes(PAGE11_FLAG_SPANS);
    assert!(
        lane_span_set.is_disjoint(&flag_span_set),
        "PAGE11_LANE_SPANS and PAGE11_FLAG_SPANS must not overlap"
    );

    let revs = [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
        Rev::CMIS_5_3,
        Rev::CMIS_5_4,
    ];
    for rev in revs {
        for (label, field_names, expected_bytes) in [
            ("Page11LaneFields", LANE_FIELDS, &lane_span_set),
            ("Page11FlagFields", FLAG_FIELDS, &flag_span_set),
        ] {
            let mut covered = BTreeSet::new();
            for &name in field_names {
                let row = CATALOG
                    .rows
                    .iter()
                    .find(|r| {
                        r.page_id == "CmisPage11hLaneStatus"
                            && r.name == name
                            && row_in_window(r, rev)
                    })
                    .unwrap_or_else(|| {
                        panic!("{label}.{name} missing from CMIS catalog at {rev:?}")
                    });
                if let Some(inst) = &row.instances {
                    for &off in inst.offsets {
                        for b in off..off + row.len {
                            assert!(
                                expected_bytes.contains(&b),
                                "{label}.{name} byte {b} at {rev:?} lies outside its Page 11h span"
                            );
                            covered.insert(b);
                        }
                    }
                } else {
                    for b in row.offset..row.offset + row.len {
                        assert!(
                            expected_bytes.contains(&b),
                            "{label}.{name} byte {b} at {rev:?} lies outside its Page 11h span"
                        );
                        covered.insert(b);
                    }
                }
            }
            assert_eq!(
                &covered, expected_bytes,
                "{label} span bytes drifted from CMIS catalog at {rev:?}"
            );
        }
    }
}

#[test]
fn nad_banks_supported_width_matrix_across_all_cmis_revisions() {
    use crate::generated::catalog::CATALOG;
    use openxcvr_core::field_catalog::{row_in_window, FieldKind};

    let mut buf = [0u8; 128];
    buf[175 - 128] = 0xA5;

    // CMIS 3.0..=5.2: nad_banks_supported does not exist (since: "5.3").
    for rev in [
        Rev::CMIS_3_0,
        Rev::CMIS_4_0,
        Rev::CMIS_5_0,
        Rev::CMIS_5_1,
        Rev::CMIS_5_2,
    ] {
        let matching: Vec<_> = CATALOG
            .rows
            .iter()
            .filter(|r| r.name == "nad_banks_supported" && row_in_window(r, rev))
            .collect();
        assert!(
            matching.is_empty(),
            "{rev:?} must not expose nad_banks_supported: {matching:?}"
        );
    }

    // CMIS 5.3: 4-bit (masks reserved upper nibble 0xA0 -> 0x05).
    let row_53 = CATALOG
        .rows
        .iter()
        .find(|r| r.name == "nad_banks_supported" && row_in_window(r, Rev::CMIS_5_3))
        .expect("CMIS 5.3 nad_banks_supported row");
    assert_eq!((row_53.kind, row_53.bit_width), (FieldKind::U4, 4));
    assert_eq!(
        crate::generated::v5_3::CmisPage01hAdvertising::decode(&buf).nad_banks_supported,
        0x05
    );

    // CMIS 5.4: 8-bit (preserves full byte 0xA5).
    let row_54 = CATALOG
        .rows
        .iter()
        .find(|r| r.name == "nad_banks_supported" && row_in_window(r, Rev::CMIS_5_4))
        .expect("CMIS 5.4 nad_banks_supported row");
    assert_eq!((row_54.kind, row_54.bit_width), (FieldKind::U8, 8));
    assert_eq!(
        crate::generated::v5_4::CmisPage01hAdvertising::decode(&buf).nad_banks_supported,
        0xA5
    );
}
