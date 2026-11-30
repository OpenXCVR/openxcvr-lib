//! Passive VDM and firmware reads, including their exact transport footprint.
use openxcvr::{
    core::{error::ModuleError, transport::Transport},
    xcvr::{
        open_bytes, open_path, open_transport,
        pure::{Reason, Support},
        Bytes, Concept, ErrorKind, OpenOptions, Xcvr,
    },
};
use std::{cell::RefCell, collections::BTreeMap, path::Path, rc::Rc};

const STEM: &str = "synthetic-cmis-5-4-qsfp-dd-vdm";
type Read = (u8, u8, usize);
type Trace = Rc<RefCell<Vec<Read>>>;

struct Pages {
    trace: Trace,
    pages: BTreeMap<u8, [u8; 256]>,
}

impl Transport for Pages {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        out: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((address, bank), (0x50, 0));
        self.trace.borrow_mut().push((page, offset, out.len()));
        let offset = usize::from(offset);
        out.copy_from_slice(&self.pages[&page][offset..offset + out.len()]);
        Ok(())
    }
    fn probe(&mut self) -> Result<(), ModuleError> {
        Ok(())
    }
    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("passive area attempted a write")
    }
}

fn module(rev: u8, flat: bool, mutate: impl FnOnce(&mut BTreeMap<u8, [u8; 256]>)) -> (Xcvr, Trace) {
    let trace = Trace::default();
    let mut pages = BTreeMap::from([(0, [0; 256]), (1, [0; 256])]);
    pages.get_mut(&0).unwrap()[..3].copy_from_slice(&[0x18, rev, u8::from(flat) << 7]);
    mutate(&mut pages);
    let handle = open_transport(
        Pages {
            trace: trace.clone(),
            pages,
        },
        OpenOptions::default(),
    )
    .unwrap();
    trace.borrow_mut().clear();
    (handle, trace)
}

#[test]
fn cmis_54_vdm_fixture_decodes_without_flags() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/cmis")
        .join(STEM);
    let mut module = open_path(path, OpenOptions::default()).unwrap();
    let result = module.vdm().unwrap();
    assert_eq!(result.standard, module.standard());
    let observables = result.vdm_observables.unwrap();
    assert_eq!(observables.len(), 7);
    assert_eq!(observables[0].instance, Some(1));
    assert_eq!(observables[0].sample, Some(100.0));
    assert_eq!(observables[0].high_alarm, Some(4096.0));
}

#[test]
fn vdm_reads_only_advertised_group_and_active_registers() {
    let (mut module, trace) = module(0x54, false, |pages| {
        pages.get_mut(&1).unwrap()[142] = 0x40;
        for page in [0x20, 0x24, 0x28, 0x2f] {
            pages.insert(page, [0; 256]);
        }
        pages.get_mut(&0x20).unwrap()[128..130].copy_from_slice(&[0x2f, 1]);
        pages.get_mut(&0x24).unwrap()[128..130].copy_from_slice(&11u16.to_be_bytes());
        pages.get_mut(&0x28).unwrap()[144..146].copy_from_slice(&19u16.to_be_bytes());
    });
    let result = module.vdm().unwrap();
    assert_eq!(result.vdm_observables.unwrap()[0].high_alarm, Some(19.0));
    assert_eq!(
        *trace.borrow(),
        [
            (0, 2, 1),
            (1, 142, 1),
            (0x2f, 128, 1),
            (0x20, 128, 128),
            (0x24, 128, 2),
            (0x28, 144, 8)
        ]
    );
}

#[test]
fn flat_or_unadvertised_vdm_never_selects_a_vdm_page() {
    for flat in [false, true] {
        let (mut module, trace) = module(0x54, flat, |_| {});
        assert_eq!(module.vdm().unwrap_err().kind(), ErrorKind::Unsupported);
        assert_eq!(
            *trace.borrow(),
            if flat {
                vec![(0, 2, 1)]
            } else {
                vec![(0, 2, 1), (1, 142, 1)]
            }
        );
    }
}

#[test]
fn firmware_reads_version_registers_without_cdb() {
    let (mut module, trace) = module(0x53, false, |pages| {
        pages.get_mut(&0).unwrap()[39..41].copy_from_slice(&[3, 17]);
        pages.get_mut(&1).unwrap()[128..130].copy_from_slice(&[2, 7]);
    });
    let result = module.firmware().unwrap();
    assert_eq!(result.standard, module.standard());
    let running = result.running_firmware.unwrap();
    assert_eq!((running.major, running.minor), (Some(3), Some(17)));
    let inactive = result.inactive_firmware.unwrap();
    assert_eq!((inactive.major, inactive.minor), (Some(2), Some(7)));
    assert!(result.firmware_management.is_none());
    assert_eq!(
        *trace.borrow(),
        [(0, 2, 1), (0, 1, 1), (0, 39, 2), (1, 128, 2)]
    );
}

#[test]
fn incomplete_vdm_capture_does_not_publish_partial_observables() {
    let mut lower = [0; 128];
    lower[..3].copy_from_slice(&[0x18, 0x54, 0]);
    let mut advertising = [0; 128];
    advertising[14] = 0x40;
    let mut descriptors = [0; 128];
    descriptors[1] = 1;
    let mut handle = open_bytes(
        Bytes::Pages(&[
            ("lower", &lower),
            ("page-01h", &advertising),
            ("page-2fh", &[0; 128]),
            ("page-20h", &descriptors),
            ("page-24h", &[0; 128]),
        ]),
        OpenOptions::default(),
    )
    .unwrap();
    assert_eq!(handle.vdm().unwrap_err().kind(), ErrorKind::NotSupplied);
    assert_eq!(
        handle.supports(Concept::VdmObservables).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    assert_eq!(
        handle.get(Concept::VdmObservables).unwrap_err().kind(),
        ErrorKind::NotSupplied
    );
}

#[test]
fn unknown_memory_model_effect_is_not_used_to_qualify_new_areas() {
    let (mut handle, trace) = module(0x50, false, |_| {});
    assert_eq!(
        handle.vdm().unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    assert!(trace.borrow().is_empty());
    assert_eq!(
        handle.supports(Concept::VdmObservables).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    assert!(trace.borrow().is_empty());
    assert_eq!(
        handle.firmware().unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    assert!(trace
        .borrow()
        .iter()
        .all(|&(page, at, len)| page == 0 && usize::from(at) + len <= 2));
    assert_eq!(
        handle.supports(Concept::InactiveFirmware).unwrap(),
        Support::Unsupported(Reason::NotSupplied)
    );
    assert!(trace
        .borrow()
        .iter()
        .all(|&(page, at, len)| page == 0 && usize::from(at) + len <= 2));
}

#[test]
fn firmware_advertisement_effect_does_not_abort_capabilities() {
    let (mut handle, trace) = module(0x50, false, |_| {});
    assert_eq!(
        handle.get(Concept::InactiveFirmware).unwrap_err().kind(),
        ErrorKind::StateChangingRead
    );
    let capabilities = handle.capabilities().unwrap();
    for concept in [
        Concept::InactiveFirmware,
        Concept::InactiveFirmwareMajor,
        Concept::InactiveFirmwareMinor,
    ] {
        let entry = capabilities
            .iter()
            .find(|entry| entry.concept == concept)
            .unwrap();
        assert_eq!(
            entry.support,
            Support::Unsupported(Reason::NotSupplied),
            "{concept:?}"
        );
        trace.borrow_mut().clear();
        assert_eq!(entry.support, handle.supports(concept).unwrap());
        assert!(trace.borrow().is_empty());
    }
}

#[test]
fn firmware_54_reads_only_advertised_passive_registers() {
    for (flat, advertised) in [(false, true), (false, false), (true, true)] {
        let (mut handle, trace) = module(0x54, flat, |pages| {
            pages.get_mut(&0).unwrap()[39..41].copy_from_slice(&[3, 17]);
            pages.get_mut(&1).unwrap()[173] = u8::from(advertised) << 6;
            if advertised && !flat {
                let mut fw = [0; 256];
                fw[128] = 0x81; // Bank A only; no fixed load or Bank B descriptors.
                fw[148..152].copy_from_slice(&[4, 9, 0x12, 0x34]);
                pages.insert(0x0d, fw);
            } else if flat {
                pages.remove(&1);
            }
        });
        let result = handle.firmware().unwrap();
        assert!(result.inactive_firmware.is_none()); // 00/00 sentinel
        assert_eq!(result.firmware_management.is_some(), advertised && !flat);
        assert!(result.firmware_image_b.is_none());
        assert!(result.firmware_fixed_image.is_none());
        if advertised && !flat {
            assert_eq!(result.firmware_image_a.unwrap().build, Some(0x1234));
        } else {
            assert!(result.firmware_image_a.is_none());
        }
        assert_eq!(
            *trace.borrow(),
            match (flat, advertised) {
                (true, _) => vec![(0, 2, 1), (0, 1, 1), (0, 39, 2)],
                (false, false) => vec![(0, 2, 1), (0, 1, 1), (1, 173, 1), (0, 39, 2), (1, 128, 2)],
                (false, true) => vec![
                    (0, 2, 1),
                    (0, 1, 1),
                    (1, 173, 1),
                    (0x0d, 128, 1),
                    (0, 39, 2),
                    (1, 128, 2),
                    (0x0d, 148, 4)
                ],
            },
            "flat={flat}, advertised={advertised}"
        );
    }
}

#[test]
fn firmware_capabilities_do_not_sample_version_bytes() {
    let (mut handle, trace) = module(0x53, false, |_| {});
    for concept in [Concept::RunningFirmwareMajor, Concept::InactiveFirmware] {
        assert_eq!(handle.supports(concept).unwrap(), Support::Supported);
    }
    assert_eq!(*trace.borrow(), [(0, 1, 1), (0, 2, 1), (0, 1, 1)]);
    trace.borrow_mut().clear();
    assert_eq!(
        handle
            .get(Concept::RunningFirmwareMajor)
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(*trace.borrow(), [(0, 1, 1), (0, 39, 2)]);
}
