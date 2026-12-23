//! Plans carried out by the library, against modules that misbehave the way real ones do.
//! Expected wire bytes are literal.
use openxcvr::xcvr::{
    apply_control, open_transport, run_cdb, CdbReply, ControlOutcome, ErrorKind, OpenOptions,
    Standard,
};
use openxcvr::{TransportErrorKind, Xcvr};
use openxcvr_core::{error::ModuleError, transport::Transport, Family, Rev};
use std::{collections::BTreeMap, time::Duration};

const STANDARD: Standard = Standard {
    family: Family::Cmis,
    reported_revision: 0x53,
    decoded_revision: Rev::CMIS_5_3,
    assumed: false,
};
const NOW: Duration = Duration::ZERO;
const SOON: Duration = Duration::from_secs(5);

type Write = (u8, u8, Vec<u8>);

/// A CMIS module at bank 0 with writable memory and a scripted CDB mailbox.
#[derive(Clone)]
struct Module {
    pages: BTreeMap<(u8, u8), u8>,
    writes: Vec<Write>,
    /// Writes are carried but the value does not stay.
    discards_writes: bool,
    /// Reads that fail after the last write before the module answers again.
    silent_reads: u32,
    /// Index of the write that fails.
    failing_write: Option<usize>,
    /// What the transport promises about a two-byte write.
    whole_writes: bool,
    /// CDB statuses after the trigger, in order; the last one stays.
    statuses: Vec<u8>,
    /// Page 9Fh from byte 134, published with the final status.
    reply: Vec<u8>,
}

impl Module {
    fn new() -> Self {
        let mut module = Self {
            pages: BTreeMap::new(),
            writes: Vec::new(),
            discards_writes: false,
            silent_reads: 0,
            failing_write: None,
            whole_writes: false,
            statuses: vec![1],
            reply: vec![0, 0],
        };
        module.put(0, 0, &[0x19, 0x53, 0, 6]);
        module.put(0, 26, &[0x40]);
        module.put(0, 37, &[1]);
        module.put(1, 163, &[0x40, 0, 0]);
        module
    }

    fn put(&mut self, page: u8, offset: u8, bytes: &[u8]) {
        for (i, byte) in bytes.iter().enumerate() {
            self.pages.insert((page, offset + i as u8), *byte);
        }
    }

    fn handle(&self) -> Xcvr {
        open_transport(self.clone(), OpenOptions::default()).unwrap()
    }
}

impl Transport for Module {
    fn read(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((address, bank), (0x50, 0));
        if !self.writes.is_empty() && self.silent_reads > 0 {
            self.silent_reads -= 1;
            return Err(ModuleError::Io("no answer".into()));
        }
        let triggered = self
            .writes
            .last()
            .is_some_and(|w| (w.0, w.1) == (0x9f, 128));
        if (page, offset) == (0, 37) && triggered {
            let status = self.statuses[0];
            self.put(0, 37, &[status]);
            if self.statuses.len() > 1 {
                self.statuses.remove(0);
            } else if status & 0x80 == 0 {
                self.put(0x9f, 134, &self.reply.clone());
            }
        }
        for (i, byte) in buf.iter_mut().enumerate() {
            *byte = self.pages[&(page, offset + i as u8)];
        }
        Ok(())
    }

    fn write(
        &mut self,
        address: u8,
        page: u8,
        bank: u8,
        offset: u8,
        data: &[u8],
    ) -> Result<(), ModuleError> {
        assert_eq!((address, bank), (0x50, 0));
        if self.failing_write == Some(self.writes.len()) {
            return Err(ModuleError::Io("write lost".into()));
        }
        self.writes.push((page, offset, data.to_vec()));
        if !self.discards_writes {
            self.put(page, offset, data);
        }
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("nothing here probes")
    }

    fn keeps_short_writes_whole(&self) -> bool {
        self.whole_writes
    }
}

#[test]
fn a_control_is_judged_by_what_the_module_shows_afterwards() {
    let mut module = Module::new();
    let plan = module.handle().plan_low_power(true).unwrap();
    assert_eq!(
        apply_control(&mut module, &plan, NOW).unwrap(),
        ControlOutcome::Confirmed
    );
    assert_eq!(module.writes, [(0, 26, vec![0x50])]);

    // Asking again changes nothing, and says so.
    let plan = module.handle().plan_low_power(true).unwrap();
    assert_eq!(
        apply_control(&mut module, &plan, NOW).unwrap(),
        ControlOutcome::Unchanged
    );

    // The write is acknowledged but its value does not stay.
    let mut held = Module::new();
    held.discards_writes = true;
    let plan = held.handle().plan_low_power(true).unwrap();
    assert_eq!(
        apply_control(&mut held, &plan, Duration::from_millis(30)).unwrap(),
        ControlOutcome::NotHeld
    );
    assert_eq!(held.writes.len(), 1, "a write is never repeated");
}

#[test]
fn a_control_waits_for_a_module_that_stops_answering() {
    let mut module = Module::new();
    module.silent_reads = 3;
    let plan = module.handle().plan_low_power(true).unwrap();
    assert_eq!(
        apply_control(&mut module, &plan, SOON).unwrap(),
        ControlOutcome::Confirmed
    );

    let mut gone = Module::new();
    gone.silent_reads = u32::MAX;
    let error = apply_control(&mut gone, &plan, NOW).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Transport);
    let detail = error.transport_detail().unwrap();
    assert!(detail.write_may_have_applied, "the write went out");
}

#[test]
fn a_control_that_fails_midway_says_an_earlier_write_applied() {
    use openxcvr::xcvr::ControlLanes;
    let mut module = Module::new();
    module.put(1, 142, &[1]);
    module.put(1, 155, &[2]);
    module.put(0x10, 130, &[0]);
    // Two banks of lanes make two writes; the second bank is not reached.
    let plan = {
        struct Banked(Module);
        impl Transport for Banked {
            fn read(
                &mut self,
                address: u8,
                page: u8,
                _: u8,
                offset: u8,
                buf: &mut [u8],
            ) -> Result<(), ModuleError> {
                self.0.read(address, page, 0, offset, buf)
            }
            fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
                unreachable!()
            }
            fn probe(&mut self) -> Result<(), ModuleError> {
                unreachable!()
            }
        }
        open_transport(Banked(module.clone()), OpenOptions::default())
            .unwrap()
            .plan_tx_disable(ControlLanes::All, true)
            .unwrap()
    };
    assert_eq!(plan.writes().len(), 2);
    struct FailsAt(usize, usize);
    impl Transport for FailsAt {
        fn read(&mut self, _: u8, _: u8, _: u8, _: u8, _: &mut [u8]) -> Result<(), ModuleError> {
            unreachable!("nothing is confirmed after a failed write")
        }
        fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
            self.1 += 1;
            if self.1 > self.0 {
                return Err(ModuleError::Io("write lost".into()));
            }
            Ok(())
        }
        fn probe(&mut self) -> Result<(), ModuleError> {
            unreachable!()
        }
    }
    let uncertain = |before| {
        apply_control(&mut FailsAt(before, 0), &plan, NOW)
            .unwrap_err()
            .transport_detail()
            .is_some_and(|detail| detail.write_may_have_applied)
    };
    assert!(!uncertain(0));
    assert!(uncertain(1));
}

#[test]
fn a_cdb_command_returns_the_modules_verified_answer() {
    let mut module = Module::new();
    module.statuses = vec![0x81, 0x82, 1];
    module.silent_reads = 2;
    module.reply = vec![3, !(7 + 8 + 9), 7, 8, 9];
    assert_eq!(
        run_cdb(&mut module, STANDARD, 0x0041, &[], SOON).unwrap(),
        CdbReply {
            status: 1,
            bytes: vec![7, 8, 9]
        }
    );
    assert_eq!(
        module.writes,
        [
            (0x9f, 130, vec![0, 0, 0, !0x41, 0, 0]),
            (0x9f, 128, vec![0, 0x41])
        ]
    );

    // This one starts a command only on a whole two-byte write.
    let mut whole = Module::new();
    whole.put(1, 165, &[0x80]);
    whole.whole_writes = true;
    assert_eq!(
        run_cdb(&mut whole, STANDARD, 0x0041, &[], SOON)
            .unwrap()
            .status,
        1
    );

    // The module's refusal is an answer too.
    let mut refusing = Module::new();
    refusing.statuses = vec![0x81, 0x45];
    assert_eq!(
        run_cdb(&mut refusing, STANDARD, 0x8001, &[5], SOON).unwrap(),
        CdbReply {
            status: 0x45,
            bytes: vec![]
        }
    );
}

#[test]
fn a_cdb_command_without_a_trustworthy_answer_is_an_error() {
    let mut endless = Module::new();
    endless.statuses = vec![0x81];
    let error = run_cdb(&mut endless, STANDARD, 0x0041, &[], NOW).unwrap_err();
    let detail = error.transport_detail().unwrap();
    assert_eq!(detail.kind, TransportErrorKind::Timeout);
    assert!(detail.write_may_have_applied);

    let mut corrupt = Module::new();
    corrupt.reply = vec![1, 0, 7];
    let error = run_cdb(&mut corrupt, STANDARD, 0x0041, &[], SOON).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    let detail = error.transport_detail().unwrap();
    assert_eq!(detail.kind, TransportErrorKind::Protocol);
    assert!(detail.write_may_have_applied, "the module ran the command");

    let mut gone = Module::new();
    gone.failing_write = Some(1);
    let error = run_cdb(&mut gone, STANDARD, 0x0041, &[], SOON).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Transport);
    assert!(error.transport_detail().unwrap().write_may_have_applied);
}

#[test]
fn a_cdb_command_is_refused_before_anything_is_written() {
    let refused = |change: fn(&mut Module), standard, opcode, payload: &[u8]| {
        let mut module = Module::new();
        change(&mut module);
        let error = run_cdb(&mut module, standard, opcode, payload, SOON).unwrap_err();
        assert!(module.writes.is_empty());
        let detail = error.transport_detail().map(|detail| detail.kind);
        (error.kind(), detail)
    };
    let kind = |kind| (kind, None);
    let unchanged: fn(&mut Module) = |_| {};
    assert_eq!(
        refused(|m| m.put(0, 1, &[0x52]), STANDARD, 0x0041, &[]),
        kind(ErrorKind::InvalidData)
    );
    for reserved in [0x00, 0xc0] {
        let none: fn(&mut Module) = if reserved == 0 {
            |m| m.put(1, 163, &[0])
        } else {
            |m| m.put(1, 163, &[0xc0])
        };
        assert_eq!(
            refused(none, STANDARD, 0x0041, &[]),
            kind(ErrorKind::Unsupported)
        );
    }
    // An untriggered command would leave the last one's success in place.
    assert_eq!(
        refused(|m| m.put(1, 165, &[0x80]), STANDARD, 0x0041, &[]),
        kind(ErrorKind::Unsupported)
    );
    assert_eq!(
        refused(|m| m.put(0, 2, &[0x80]), STANDARD, 0x0041, &[]),
        kind(ErrorKind::Unsupported)
    );
    assert_eq!(
        refused(|m| m.put(0, 37, &[0x81]), STANDARD, 0x0041, &[]),
        (ErrorKind::Transport, Some(TransportErrorKind::Busy))
    );
    assert_eq!(
        refused(unchanged, STANDARD, 0x0041, &[0; 121]),
        kind(ErrorKind::InvalidRequest)
    );
    let cmis3 = Standard {
        reported_revision: 0x30,
        decoded_revision: Rev::CMIS_3_0,
        ..STANDARD
    };
    assert_eq!(
        refused(unchanged, cmis3, 0x0100, &[]),
        kind(ErrorKind::Unsupported)
    );
    let sff = Standard {
        family: Family::Sff8636,
        ..STANDARD
    };
    assert_eq!(
        refused(unchanged, sff, 0x0100, &[]),
        kind(ErrorKind::Unsupported)
    );
}
