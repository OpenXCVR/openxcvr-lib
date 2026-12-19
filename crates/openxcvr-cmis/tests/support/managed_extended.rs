use super::*;
use std::time::{Duration, UNIX_EPOCH};

fn review() -> CdbReview {
    let mut old = facts().qualification;
    // CMIS 5.3 §8.23 Tables 8-179 (134..135) and 8-180 (136..255);
    // page-9fh-cdb-message.yaml records passive reads for the full window.
    let (reply_range, classes) = &mut old.reads[2];
    *reply_range = range(134, 122, 0x9f);
    classes.resize(122, classes[0].clone());
    CdbReview {
        module: old.identity.module,
        revision: Rev::CMIS_5_3,
        opcodes: vec![
            0x0040, 0x0041, 0x0100, 0x0101, 0x0102, 0x0103, 0x0104, 0x0107, 0x0210, 0x0211, 0x0220,
            0x0230, 0x0280, 0x0290, 0x0380, 0x0400, 0x0402,
        ],
        reference: old.reference,
        wall_valid_until: UNIX_EPOCH + Duration::from_secs(1),
        reads: old.reads,
        writes: vec![range(128, 128, 0x9f)],
        backend_read_limit: old.backend_read_limit,
        backend_write_limit: old.backend_write_limit,
        stop_terminated_writes: old.stop_terminated_writes,
        read_nack_preserves_custody: old.read_nack_preserves_custody,
        selector_authority_ready: old.selector_authority_ready,
        durable_audit_ready: old.durable_audit_ready,
        exclusion_enforceable: old.exclusion_enforceable,
    }
}
fn admission_facts() -> CdbAdmissionFacts {
    let old = facts();
    CdbAdmissionFacts {
        identity: old.identity,
        revision_byte: old.revision_byte,
        capabilities: old.capabilities,
        operating_state: old.operating_state,
        no_outstanding_cdb: old.no_outstanding_cdb,
        advertised_completion: None,
        historical_0041: None,
    }
}
fn admission<'a>(facts: &'a CdbAdmissionFacts, review: &'a CdbReview) -> CdbAdmission<'a> {
    CdbAdmission {
        facts,
        review,
        bounds: bounds(),
        wall_now: UNIX_EPOCH,
        now: MonoTime(0),
    }
}

#[test]
fn reviewed_wall_validity_rebases_and_fails_closed() {
    let q = review();
    assert_eq!(
        q.monotonic_deadline(UNIX_EPOCH, MonoTime(17)),
        Some(MonoTime(1_000_000_017))
    );
    assert_eq!(q.monotonic_deadline(q.wall_valid_until, MonoTime(4)), None);
    assert_eq!(q.monotonic_deadline(UNIX_EPOCH, MonoTime(u64::MAX)), None);
}

#[test]
fn extended_admission_uses_capability_and_command_revision() {
    use openxcvr_cmis::adapter::cdb::CdbOp;
    for cap in Rev::CMIS_CAPABILITIES {
        let mut q = review();
        let mut f = admission_facts();
        q.revision = cap.rev;
        f.revision_byte = cap.wire_byte;
        let r = CdbRequest {
            revision: cap.rev,
            lpl: &[0, 0, 1, 0],
            ..request(0x0280)
        };
        assert_eq!(
            admit_cdb(r, admission(&f, &q)).is_ok(),
            cap.managed_cdb && CdbOp::DataMonitoringControls.check_rev(cap.rev).is_ok(),
            "{:?}",
            cap.rev
        );
    }
}

#[test]
fn extended_admission_rejects_replayed_facts() {
    let q = review();
    let mut f = admission_facts();
    let mut r = request(0x0280);
    r.lpl = &[0, 0, 1, 0];
    assert!(admit_cdb(r, admission(&f, &q)).is_ok());
    f.no_outstanding_cdb = false;
    let mut r = request(0x0280);
    r.lpl = &[0, 0, 1, 0];
    assert_eq!(
        admit_cdb(r, admission(&f, &q)).err(),
        Some(CdbRefusal::MissingOrStaleFacts)
    );
    f.no_outstanding_cdb = true;
    f.capabilities.stamp.source = ObservationSource::Supplied;
    assert_eq!(
        admit_cdb(request(0x0380), admission(&f, &q)).err(),
        Some(CdbRefusal::MissingOrStaleFacts)
    );
}

#[test]
fn excluded_or_transaction_only_opcodes_are_refused_as_raw_requests() {
    let f = admission_facts();
    let mut q = review();
    for (opcode, lpl) in [
        (0x0004, &[][..]),
        (0x0104, &[0, 0, 0, 0]),
        (0x0109, &[0, 0, 0x0f, 0xa0]),
        (0x010a, &[]),
        (0x011f, &[]),
        (0x0200, &[0, 0, 0, 0]),
        (0x0404, &[1]),
        (0xffff, &[]),
    ] {
        // An explicit review isn't a substitute for a managed contract.
        q.opcodes.push(opcode);
        assert_eq!(
            admit_cdb(
                CdbRequest {
                    lpl,
                    ..request(opcode)
                },
                admission(&f, &q)
            )
            .err(),
            Some(CdbRefusal::RequestNotAdmitted),
            "{opcode:04x}"
        );
    }
}

#[test]
fn extended_admission_requires_ready_and_matching_review() {
    let mut f = admission_facts();
    let mut q = review();
    let admit = |f: &CdbAdmissionFacts, q: &CdbReview| {
        admit_cdb(
            CdbRequest {
                lpl: &[0, 0, 1, 0],
                ..request(0x0280)
            },
            admission(f, q),
        )
    };
    assert!(admit(&f, &q).is_ok());
    f.operating_state = CdbOperatingState::QualifiedModuleLowPwr;
    assert_eq!(admit(&f, &q).err(), Some(CdbRefusal::OperatingState));
    f.operating_state = CdbOperatingState::ModuleReady;
    let module = std::mem::replace(&mut q.module, "different-module".into());
    assert_eq!(admit(&f, &q).err(), Some(CdbRefusal::Qualification));
    q.module = module;
    q.opcodes.retain(|op| *op != 0x0280);
    assert_eq!(admit(&f, &q).err(), Some(CdbRefusal::Qualification));
}

#[test]
fn managed_firmware_refuses_wrong_header_and_epl_only_without_pages() {
    use openxcvr_cmis::ops::firmware::*;
    let (f, q) = (admission_facts(), review());
    let mut adv = vec![0; 18];
    adv[2] = 2;
    adv[5] = 1;
    let call = |bytes, header: &[u8]| {
        let features = observation(range(136, 18, 0x9f), bytes, 0);
        begin_managed_download(7, header, 2, &features, admission(&f, &q))
    };
    assert!(call(adv.clone(), &[1, 2]).is_ok());
    assert_eq!(
        call(adv.clone(), &[1]).err(),
        Some(ManagedFirmwareError::HeaderSize)
    );
    adv[5] = 0x10;
    assert_eq!(
        call(adv, &[1, 2]).err(),
        Some(ManagedFirmwareError::WriteMechanism)
    );
}

#[derive(Debug, Clone, Copy)]
enum Wire<'a> {
    Read(u8, u8, &'a [u8]),
    Write(u8, &'a [u8]),
    UnconfirmedWrite(u8, &'a [u8]),
    EplWrite(u8, u8, &'a [u8], bool),
    Select(u8),
}
use Wire::*;

fn trace(
    mut step: impl FnMut(CdbEvent, &CdbLiveFacts, MonoTime) -> Vec<CdbAction>,
    admission: CdbAdmission<'_>,
    script: &[Wire<'_>],
) -> Vec<CdbAction> {
    use openxcvr_core::selector::*;
    let mut live = CdbLiveFacts {
        identity: admission.facts.identity.clone(),
        ..live()
    };
    let mut now = admission.now.0;
    let mut observed = vec![];
    for op in script {
        let action = loop {
            let mut effects = step(CdbEvent::Drive, &live, MonoTime(now));
            assert_eq!(effects.len(), 1, "expected {op:?}, got {effects:?}");
            match effects.pop().unwrap() {
                CdbAction::WaitUntil(t) => now = t.0,
                action => break action,
            }
        };
        let id = match (&action, op) {
            (CdbAction::RequireSelection { id, target }, Select(page)) => {
                assert_eq!(
                    *target,
                    Selection {
                        address: 0x50,
                        bank: 0,
                        page: *page
                    }
                );
                let byte = ByteClassification::from_masks(
                    255,
                    0,
                    0,
                    0,
                    &[ReadEffect::None],
                    ChangeSource::Dynamic,
                );
                let footprint = ReadFootprint {
                    revision: Rev::CMIS_5_3,
                    address: 0x50,
                    lower: std::array::from_fn(|_| byte.clone()),
                    upper_page00: std::array::from_fn(|_| byte.clone()),
                };
                let layout = SelectorLayout::cmis_banked(Rev::CMIS_5_3, &footprint).unwrap();
                let s = SelectorState::new(live.identity.generation, live.identity.epoch);
                let plan =
                    selector_plan(&s, *target, &layout, OperationId(100 + id.sequence())).unwrap();
                let mut s = selector_begin(&s, &plan);
                while let Some(p) = s.pending() {
                    s = selector_complete(
                        &s,
                        &SelectorSuppliedResult {
                            stamp: p.stamp,
                            result: SelectorResult::Read(RangeOutcome::Bytes(vec![0, *page])),
                        },
                    )
                    .state;
                }
                live.selection = Some(CdbSelectionEvidence {
                    for_step: *id,
                    core: s,
                });
                observed.extend(step(
                    CdbEvent::SelectionConfirmed { id: *id },
                    &live,
                    MonoTime(now),
                ));
                continue;
            }
            (CdbAction::Read(r), Read(page, offset, b)) => {
                assert_eq!(r.range(), range(*offset, b.len() as u16, *page));
                r.id()
            }
            (CdbAction::Write(w), Write(offset, b) | UnconfirmedWrite(offset, b)) => {
                assert_eq!(w.range(), range(*offset, b.len() as u16, 0x9f));
                assert_eq!(w.bytes(), *b);
                w.id()
            }
            (CdbAction::Write(w), EplWrite(page, offset, b, _)) => {
                assert_eq!(w.range(), range(*offset, b.len() as u16, *page));
                assert_eq!(w.bytes(), *b);
                w.id()
            }
            _ => panic!("expected {op:?}, got {action:?}"),
        };
        let effects = step(
            CdbEvent::Dispatched {
                id,
                at: MonoTime(now),
            },
            &live,
            MonoTime(now),
        );
        if effects
            .iter()
            .any(|e| matches!(e, CdbAction::InvalidateSelector(_)))
        {
            live.selection = None;
        }
        observed.extend(effects);
        now += 1;
        let event = match op {
            Read(page, offset, b) => {
                let mut obs = observation(range(*offset, b.len() as u16, *page), b.to_vec(), now);
                obs.stamp.generation = live.identity.generation;
                obs.stamp.epoch = live.identity.epoch;
                CdbEvent::ReadResult {
                    id,
                    observation: obs,
                    exchange: CdbReadExchange::Success,
                }
            }
            Write(..) | EplWrite(_, _, _, true) => CdbEvent::WriteResult {
                id,
                outcome: ActuationOutcome::Confirmed,
                completed_at: MonoTime(now),
            },
            UnconfirmedWrite(..) | EplWrite(_, _, _, false) => CdbEvent::WriteResult {
                id,
                outcome: ActuationOutcome::Uncertain {
                    reason: "fixture write receipt lost".into(),
                },
                completed_at: MonoTime(now),
            },
            Select(..) => unreachable!(),
        };
        observed.extend(step(event, &live, MonoTime(now)));
    }
    assert!(
        step(CdbEvent::Drive, &live, MonoTime(now)).is_empty(),
        "extra transfer/replay"
    );
    observed
}

fn command_trace<'a>(
    opcode: &'a [u8; 2],
    parameters: &'a [u8],
    payload: impl IntoIterator<Item = Wire<'a>>,
    low_confirmed: bool,
    reply: impl IntoIterator<Item = Wire<'a>>,
) -> Vec<Wire<'a>> {
    // Literal envelope; neither the reducer nor the legacy encoder generates
    // these expected writes and checksums.
    let (high, low) = opcode.split_at(1);
    let mut script = vec![
        Read(0, 37, &[1]),
        Select(0x9f),
        Write(130, parameters),
        Write(134, &[0xff, 0]),
    ];
    script.extend(payload);
    script.extend([Write(128, high), Read(0, 8, &[0xc0]), Read(0, 37, &[1])]);
    script.push(if low_confirmed {
        Write(129, low)
    } else {
        UnconfirmedWrite(129, low)
    });
    if low_confirmed {
        script.extend([Read(0, 8, &[0x40]), Read(0, 37, &[1]), Select(0x9f)]);
        script.extend(reply);
    }
    script
}

#[test]
fn pm_managed_lpl_and_epl_pin_payload_and_selector_trace() {
    let mut q = review();
    q.reads
        .push((range(128, 6, 0xa0), vec![q.reads[2].1[0].clone(); 6]));
    let mut f = admission_facts();
    f.capabilities.outcome = RangeOutcome::Bytes(vec![0x41, 0, 0, 0]);
    let a = admission(&f, &q);
    for (op, param, tail, expect) in [
        (
            [2, 0x10],
            &[0, 0, 5, 0xe7][..],
            vec![
                Read(0x9f, 134, &[6, 0xea]),
                Read(0x9f, 136, &[1, 2, 3, 4, 5, 6]),
            ],
            false,
        ),
        (
            [2, 0x11],
            &[0, 0, 5, 0xe6][..],
            vec![
                Read(0x9f, 134, &[0xf0, 0xea]),
                Select(0xa0),
                Read(0xa0, 128, &[1, 2, 3, 4, 5, 6]),
            ],
            true,
        ),
    ] {
        let r = CdbRequest {
            lpl: &[0, 1, 0, 0, 0],
            ..request(u16::from_be_bytes(op))
        };
        let mut cmd = admit_cdb(r, a).unwrap();
        trace(
            |e, l, t| cmd.step(e, l, t).unwrap(),
            a,
            &command_trace(&op, param, [Write(136, &[0, 1, 0, 0, 0])], true, tail),
        );
        let raw = match cmd.reply().unwrap() {
            ManagedCdbReply::PmModuleLpl(reply) if !expect => reply.pm_records,
            ManagedCdbReply::PmModuleEpl(reply) if expect => reply,
            other => panic!("{other:?}"),
        };
        assert_eq!(raw, [1, 2, 3, 4, 5, 6]);
    }
    q.reads.pop();
    let r = CdbRequest {
        lpl: &[0, 1, 0, 0, 0],
        ..request(0x0211)
    };
    assert_eq!(
        admit_cdb(r, admission(&f, &q)).err(),
        Some(CdbRefusal::Qualification)
    );
}

#[test]
fn rmon_managed_reads_full_reply_and_rejects_out_of_bounds_lengths() {
    // CMIS 5.3 §9.8.7 Table 9-38: two request bytes, exactly 120 reply
    // bytes, split into 72 bytes of U48 and 48 bytes of U32 counters.
    let f = admission_facts();
    let mut q = review();
    let request = || CdbRequest {
        lpl: &[1, 3],
        ..request(0x0220)
    };
    let mut body = [1; 120];
    body[72..].fill(2);
    let a = admission(&f, &q);
    for (length, reason) in [
        (120, None),
        (119, Some(CdbInvalidReply::Truncated)),
        (121, Some(CdbInvalidReply::ReservedLength)),
    ] {
        let mut cmd = admit_cdb(request(), a).unwrap();
        let header = [length, 0x57];
        let mut reads = vec![Read(0x9f, 134, &header)];
        if reason.is_none() {
            reads.extend(
                (136..=248)
                    .step_by(8)
                    .zip(body.chunks_exact(8))
                    .map(|(offset, bytes)| Read(0x9f, offset, bytes)),
            );
        }
        trace(
            |e, l, t| cmd.step(e, l, t).unwrap(),
            a,
            &command_trace(
                &[2, 0x20],
                &[0, 0, 2, 0xd7],
                [Write(136, &[1, 3])],
                true,
                reads,
            ),
        );
        assert_eq!(cmd.evidence().actual_reply_length, Some(length));
        if let Some(reason) = reason {
            assert!(cmd.reply().is_none());
            assert!(matches!(
                cmd.failure(), Some(CdbOutcome::InvalidReply { reason: actual, .. }) if *actual == reason
            ));
        } else {
            assert!(cmd.failure().is_none());
            assert_eq!(cmd.evidence().checksum_valid, Some(true));
            let Some(ManagedCdbReply::RmonStatistics(reply)) = cmd.reply() else {
                panic!("expected RMON reply");
            };
            assert_eq!(reply.rmon_u48_counters, [1; 72]);
            assert_eq!(reply.rmon_u32_counters, [2; 48]);
        }
    }

    // A review grant one byte short of the full range cannot admit 0220h.
    let (reply_range, classes) = &mut q.reads[2];
    reply_range.len -= 1;
    classes.pop();
    assert_eq!(
        admit_cdb(request(), admission(&f, &q)).err(),
        Some(CdbRefusal::Qualification)
    );
}

#[test]
fn chunk_fed_firmware_wire_trace_uncertain_fencing_and_explicit_abort() {
    use openxcvr_cmis::ops::firmware::*;
    let q = review();
    let mut advertised = vec![0; 18];
    advertised[1] = 1; // 0102h advertised
    advertised[2] = 2;
    advertised[5] = 0x11; // both mechanisms, but Page 01h has no EPL pages
    let adv = observation(range(136, 18, 0x9f), advertised, 0);
    let empty_reply = [Read(0x9f, 134, &[0, 0])];
    for confirmed in [true, false] {
        let next = |step: u64| {
            let mut f = admission_facts();
            f.identity.operation = OperationId(10 + step);
            f
        };
        let admission_at = |f, now| CdbAdmission {
            now: MonoTime(now),
            bounds: CdbBounds {
                preflight_deadline: MonoTime(now + 100),
                operation_deadline: MonoTime(now + 900),
                ..bounds()
            },
            ..admission(f, &q)
        };
        let f = next(0);
        let a = admission_at(&f, 0);
        let mut start = begin_managed_download(7, &[1, 2], 2, &adv, a).unwrap();
        trace(
            |e, l, t| start.step(e, l, t).unwrap(),
            a,
            &command_trace(
                &[1, 1],
                &[0, 0, 10, 0xe9],
                [Write(136, &[0, 0, 0, 7, 0, 0, 0, 0]), Write(144, &[1, 2])],
                true,
                empty_reply,
            ),
        );
        let ManagedFirmwareTransition::Ready(ready) = start.finish().unwrap() else {
            panic!()
        };
        assert_eq!(ready.next_offset(), 0);
        let f = next(1);
        let a = admission_at(&f, 50);
        let mut block = ready.write_chunk(0, &[3, 4, 5], a).unwrap();
        trace(
            |e, l, t| block.step(e, l, t).unwrap(),
            a,
            &command_trace(
                &[1, 3],
                &[0, 0, 7, 0xe8],
                [Write(136, &[0, 0, 0, 0, 3, 4, 5])],
                true,
                empty_reply,
            ),
        );
        let ManagedFirmwareTransition::Ready(ready) = block.finish().unwrap() else {
            panic!()
        };
        assert_eq!(ready.next_offset(), 3);
        let f = next(2);
        let a = admission_at(&f, 100);
        let mut block = ready.write_chunk(3, &[6, 7], a).unwrap();
        let effects = trace(
            |e, l, t| block.step(e, l, t).unwrap(),
            a,
            &command_trace(
                &[1, 3],
                &[0, 0, 6, 0xe5],
                [Write(136, &[0, 0, 0, 3, 6, 7])],
                confirmed,
                empty_reply,
            ),
        );
        let f = next(3);
        let a = admission_at(&f, 150);
        match block.finish().unwrap() {
            ManagedFirmwareTransition::Ready(ready) if confirmed => {
                assert_eq!(ready.next_offset(), 5);
                let mut complete = ready.complete(a).unwrap();
                trace(
                    |e, l, t| complete.step(e, l, t).unwrap(),
                    a,
                    &command_trace(&[1, 7], &[0, 0, 0, 0xf7], [], true, empty_reply),
                );
                assert!(matches!(
                    complete.finish().unwrap(),
                    ManagedFirmwareTransition::Complete(DownloadOutcome {
                        chunks_written: 2,
                        total_bytes: 7
                    })
                ));
            }
            ManagedFirmwareTransition::Uncertain {
                opcode: 0x0103,
                confirmed_body_bytes: 3,
                outcome,
            } if !confirmed => {
                assert!(matches!(
                    *outcome,
                    CdbOutcome::AmbiguousAfterTrigger {
                        reason: CdbStopReason::Transport,
                        ..
                    }
                ));
                assert!(effects.iter().any(|e| matches!(
                    e,
                    CdbAction::Quarantine {
                        trigger_may_have_executed: true,
                        ..
                    }
                )));
                let mut busy = f.clone();
                busy.no_outstanding_cdb = false;
                assert_eq!(
                    abort_managed_download(&adv, admission_at(&busy, 150)).err(),
                    Some(ManagedFirmwareError::Cdb(CdbRefusal::MissingOrStaleFacts))
                );
                // The owner, not the reducer, re-establishes a free mailbox.
                let mut abort = abort_managed_download(&adv, a).unwrap();
                trace(
                    |e, l, t| abort.step(e, l, t).unwrap(),
                    a,
                    &command_trace(&[1, 2], &[0, 0, 0, 0xfc], [], true, empty_reply),
                );
                assert!(matches!(
                    abort.finish().unwrap(),
                    ManagedFirmwareTransition::Aborted
                ));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn extended_refuses_unreviewed_transfer_shape_and_empty_reply_checksum() {
    let f = admission_facts();
    let mut q = review();
    let mut r = request(0x0280);
    r.lpl = &[0, 0, 1, 0];
    q.writes = (128..=139).map(|offset| range(offset, 1, 0x9f)).collect();
    assert_eq!(
        admit_cdb(r, admission(&f, &q)).err(),
        Some(CdbRefusal::Qualification)
    );
    q.backend_write_limit = 1;
    assert!(admit_cdb(
        CdbRequest {
            lpl: &[0, 0, 1, 0],
            ..request(0x0280)
        },
        admission(&f, &q)
    )
    .is_ok());

    let q = review();
    let a = admission(&f, &q);
    let mut cmd = admit_cdb(
        CdbRequest {
            lpl: &[0, 0, 1, 0],
            ..request(0x0280)
        },
        a,
    )
    .unwrap();
    let effects = trace(
        |e, l, t| cmd.step(e, l, t).unwrap(),
        a,
        &command_trace(
            &[2, 0x80],
            &[0, 0, 4, 0x78],
            [Write(136, &[0, 0, 1, 0])],
            true,
            [Read(0x9f, 134, &[0, 1])],
        ),
    );
    assert!(cmd.reply().is_none());
    assert!(matches!(
        cmd.failure(),
        Some(CdbOutcome::InvalidReply {
            reason: CdbInvalidReply::Checksum,
            ..
        })
    ));
    assert!(effects
        .iter()
        .any(|e| matches!(e, CdbAction::Quarantine { .. })));
}

#[test]
fn firmware_size_offset_and_generation_gates_refuse_before_io() {
    use openxcvr_cmis::ops::firmware::*;
    let q = review();
    let mut f = admission_facts();
    let a = admission(&f, &q);
    // kmod 4a68684a, fw.c:93,114-115: ext=14 advertises 120 bytes,
    // enough to exercise the 116-byte LPL cap; ext=0 would cap LPL at 8.
    let adv = observation(
        range(136, 18, 0x9f),
        [0, 0, 0, 0, 14, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0].to_vec(),
        0,
    );
    assert_eq!(
        begin_managed_download(0, &[], 1, &adv, a).err(),
        Some(ManagedFirmwareError::ImageSize)
    );
    assert_eq!(
        begin_managed_download(117, &[], 1, &adv, a).err(),
        Some(ManagedFirmwareError::ImageSize)
    );
    assert!(begin_managed_download(2 * 1024 * 1024, &[], 20_000, &adv, a).is_ok());
    assert_eq!(
        abort_managed_download(&adv, a).err(),
        Some(ManagedFirmwareError::AbortUnsupported)
    );
    let ready = || {
        let mut cmd = begin_managed_download(117, &[], 2, &adv, a).unwrap();
        trace(
            |e, l, t| cmd.step(e, l, t).unwrap(),
            a,
            &command_trace(
                &[1, 1],
                &[0, 0, 8, 0x80],
                [Write(136, &[0, 0, 0, 117, 0, 0, 0, 0])],
                true,
                [Read(0x9f, 134, &[0, 0])],
            ),
        );
        let ManagedFirmwareTransition::Ready(ready) = cmd.finish().unwrap() else {
            panic!()
        };
        ready
    };
    assert_eq!(
        ready()
            .write_chunk(
                0,
                &[0; 116],
                CdbAdmission {
                    now: MonoTime(30),
                    ..a
                }
            )
            .err(),
        Some(ManagedFirmwareError::Identity)
    );
    let mut next = f.clone();
    next.identity.operation = OperationId(11);
    let b = CdbAdmission {
        facts: &next,
        now: MonoTime(30),
        ..a
    };
    for (offset, len) in [(1, 1), (0, 0), (0, 117)] {
        assert_eq!(
            ready().write_chunk(offset, &[0; 117][..len], b).err(),
            Some(ManagedFirmwareError::Chunk)
        );
    }
    assert_eq!(
        ready().complete(b).err(),
        Some(ManagedFirmwareError::Incomplete)
    );
    f.identity.generation = ModuleGeneration(7);
    let mut bad = adv.clone();
    bad.stamp.freshness = Freshness::Historical;
    let new_identity = admission(&f, &q);
    assert_eq!(
        begin_managed_download(117, &[], 2, &bad, new_identity).err(),
        Some(ManagedFirmwareError::Features)
    );
}

#[test]
fn managed_firmware_block_mechanism_and_limit_match_kmod() {
    use openxcvr_cmis::ops::firmware::*;
    let mut q = review();
    q.writes.push(range(128, 128, 0xa0));
    // kmod 4a68684a, fw.c:93-115,181-193: cap both mechanisms by
    // 8*(ext+1); 0x11 chooses EPL only when both limits exceed 116.
    // Page 01h:163 codes (CMIS 5.3 Table 8-54) are not literal page counts.
    for (mechanism, pages, ext, expected) in [
        (0x01, 7, 255, Some((0x0103, 116))),
        (0x01, 0, 0, Some((0x0103, 8))),
        (0x10, 1, 0, Some((0x0104, 8))),
        (0x10, 0, 255, None),
        (0x10, 8, 255, None),
        (0x11, 0, 255, Some((0x0103, 116))),
        (0x11, 1, 13, Some((0x0103, 112))),
        (0x11, 1, 14, Some((0x0104, 120))),
        (0x11, 1, 255, Some((0x0104, 128))),
        (0x11, 5, 255, Some((0x0104, 1024))),
        (0x10, 7, 255, Some((0x0104, 2048))),
        (0x12, 7, 255, None),
        (0x00, 7, 255, None),
    ] {
        let mut f = admission_facts();
        f.capabilities.outcome = RangeOutcome::Bytes(vec![0x40 | pages, 0, 0, 0]);
        let a = admission(&f, &q);
        let adv = firmware_features(mechanism, ext);
        if let Some((opcode, limit)) = expected {
            assert!(begin_managed_download(limit, &[], 1, &adv, a).is_ok());
            assert_eq!(
                begin_managed_download(limit + 1, &[], 1, &adv, a).err(),
                Some(ManagedFirmwareError::ImageSize),
                "{mechanism:02x}/{pages}/{ext}"
            );
            let ready = confirm_firmware_start(1, &adv, a);
            f.identity.operation = OperationId(11);
            let block = ready
                .write_chunk(0, &[42], admission_at(&f, &q, 30))
                .unwrap();
            assert_eq!(block.exchange().audit_description().opcode, opcode);
        } else {
            assert_eq!(
                begin_managed_download(1, &[], 1, &adv, a).err(),
                Some(ManagedFirmwareError::WriteMechanism)
            );
        }
    }
}

fn firmware_features(mechanism: u8, ext: u8) -> RangeObservation {
    let mut adv = vec![0; 18];
    adv[4] = ext;
    adv[5] = mechanism;
    observation(range(136, 18, 0x9f), adv, 0)
}

fn admission_at<'a>(f: &'a CdbAdmissionFacts, q: &'a CdbReview, now: u64) -> CdbAdmission<'a> {
    CdbAdmission {
        now: MonoTime(now),
        ..admission(f, q)
    }
}

fn confirm_firmware_start(
    size: u8,
    features: &RangeObservation,
    a: CdbAdmission<'_>,
) -> openxcvr_cmis::ops::firmware::ManagedFirmwareDownload {
    use openxcvr_cmis::ops::firmware::begin_managed_download;
    let cmd = begin_managed_download(u32::from(size), &[], 1, features, a).unwrap();
    confirm_start(size, cmd, a)
}

fn confirm_start(
    size: u8,
    mut cmd: openxcvr_cmis::ops::firmware::ManagedFirmwareCommand,
    a: CdbAdmission<'_>,
) -> openxcvr_cmis::ops::firmware::ManagedFirmwareDownload {
    use openxcvr_cmis::ops::firmware::ManagedFirmwareTransition;
    trace(
        |e, l, t| cmd.step(e, l, t).unwrap(),
        a,
        &command_trace(
            &[1, 1],
            &[0, 0, 8, !(10 + size)],
            [Write(136, &[0, 0, 0, size, 0, 0, 0, 0])],
            true,
            [Read(0x9f, 134, &[0, 0])],
        ),
    );
    let ManagedFirmwareTransition::Ready(ready) = cmd.finish().unwrap() else {
        panic!("expected confirmed Start")
    };
    ready
}

fn feature_exchange(a: CdbAdmission<'_>, status: Option<u8>) -> ManagedCdbExchange {
    let mut cmd = admit_cdb(request(0x0041), a).unwrap();
    let mut body = [0; 18];
    body[4] = 31;
    body[5] = 0x10;
    trace(
        |e, l, t| cmd.step(e, l, t).unwrap(),
        a,
        &match status {
            Some(1) => command_trace(
                &[0, 0x41],
                &[0, 0, 0, 0xbe],
                [],
                true,
                [
                    Read(0x9f, 134, &[18, 0xd0]),
                    Read(0x9f, 136, &body[..8]),
                    Read(0x9f, 144, &body[8..16]),
                    Read(0x9f, 152, &body[16..]),
                ],
            ),
            Some(_) => {
                let mut script = command_trace(&[0, 0x41], &[0, 0, 0, 0xbe], [], false, []);
                *script.last_mut().unwrap() = Write(129, &[0x41]);
                script.extend([Read(0, 8, &[0x40]), Read(0, 37, status.as_slice())]);
                script
            }
            None => command_trace(&[0, 0x41], &[0, 0, 0, 0xbe], [], false, []),
        },
    );
    cmd
}

#[test]
fn rejected_0041_selects_116_byte_legacy_lpl_without_abort() {
    use openxcvr_cmis::ops::firmware::*;
    let mut q = review();
    q.opcodes.retain(|op| !matches!(op, 0x0102 | 0x0104));
    let mut f = admission_facts();
    // Even with EPL capacity, kmod 4a68684a fw.c:78-87,393-397 chooses
    // 116-byte LPL, no vendor header and no Abort for either rejection.
    f.capabilities.outcome = RangeOutcome::Bytes(vec![0x42, 0, 0, 0]);
    let mut start_facts = f.clone();
    start_facts.identity.operation = OperationId(11);
    let mut block_facts = f.clone();
    block_facts.identity.operation = OperationId(12);
    let probe = admission(&f, &q);
    let start = admission_at(&start_facts, &q, 30);
    let block = admission_at(&block_facts, &q, 60);
    for status in [0x41, 0x42] {
        let evidence = || feature_exchange(probe, Some(status));
        assert_eq!(
            begin_managed_download_from_exchange(117, &[], 1, evidence(), start).err(),
            Some(ManagedFirmwareError::ImageSize)
        );
        let cmd = begin_managed_download_from_exchange(116, &[], 1, evidence(), start).unwrap();
        let ready = confirm_start(116, cmd, start);
        let mut cmd = ready.write_chunk(0, &[0; 116], block).unwrap();
        assert_eq!(cmd.exchange().audit_description().opcode, 0x0103);
        // A definite Write failure would be Abort-eligible if advertised
        // (fw.c:196,450-458). Trace ends on rejection, with no 0102h or next
        // step, even though the Write carried a full legacy block.
        let mut script = command_trace(
            &[1, 3],
            &[0, 0, 120, 0x83],
            (136..=255).step_by(8).map(|offset| Write(offset, &[0; 8])),
            true,
            [],
        );
        script.truncate(script.len() - 2); // Status rejection: no reply header selection.
        script.push(Read(0, 37, &[0x40]));
        trace(|e, l, t| cmd.step(e, l, t).unwrap(), block, &script);
        assert!(matches!(
            cmd.finish().unwrap(),
            ManagedFirmwareTransition::Uncertain { opcode: 0x0103, outcome, .. }
                if matches!(*outcome, CdbOutcome::Failed { raw_status: 0x40, .. })
        ));
    }
}

#[test]
fn firmware_start_from_exchange_requires_settled_correlated_0041() {
    use openxcvr_cmis::ops::firmware::*;
    let mut f = admission_facts();
    f.capabilities.outcome = RangeOutcome::Bytes(vec![0x42, 0, 0, 0]);
    let mut q = review();
    q.writes.push(range(128, 128, 0xa0));
    let probe = admission(&f, &q);
    let mut next = f.clone();
    next.identity.operation = OperationId(11);
    let start = admission_at(&next, &q, 30);
    for exchange in [
        admit_cdb(request(0x0041), probe).unwrap(),
        feature_exchange(probe, Some(0x45)),
        feature_exchange(probe, None),
        admit_cdb(request(0x0100), probe).unwrap(),
    ] {
        assert_eq!(
            begin_managed_download_from_exchange(1, &[], 1, exchange, start).err(),
            Some(ManagedFirmwareError::Features)
        );
    }
    let rejection = || feature_exchange(probe, Some(0x41));
    for (facts, now) in [
        (&f, 30),   // Same operation ID, not a continuation.
        (&next, 0), // Before the exchange finished.
    ] {
        assert_eq!(
            begin_managed_download_from_exchange(
                1,
                &[],
                1,
                rejection(),
                admission_at(facts, &q, now)
            )
            .err(),
            Some(ManagedFirmwareError::Identity)
        );
    }
    for scope in ["module", "generation", "epoch"] {
        let mut other = next.clone();
        match scope {
            "module" => other.identity.module = "other".into(),
            "generation" => other.identity.generation.0 += 1,
            _ => other.identity.epoch.0 += 1,
        }
        assert_eq!(
            begin_managed_download_from_exchange(
                1,
                &[],
                1,
                rejection(),
                admission_at(&other, &q, 30)
            )
            .err(),
            Some(ManagedFirmwareError::Identity),
            "{scope}"
        );
    }
    // Successful exchanges still use the feature body: 0x10 selects EPL
    // here, so one 117-byte block fits; legacy LPL would refuse this budget.
    let cmd =
        begin_managed_download_from_exchange(117, &[], 1, feature_exchange(probe, Some(1)), start)
            .unwrap();
    let ready = confirm_start(117, cmd, start);
    next.identity.operation = OperationId(12);
    assert_eq!(
        ready
            .write_chunk(0, &[7; 117], admission_at(&next, &q, 60))
            .unwrap()
            .exchange()
            .audit_description()
            .opcode,
        0x0104
    );
}

#[test]
fn epl_firmware_trace_stages_header_then_lpl_then_epl_like_kmod() {
    epl_firmware_trace(None);
}

#[test]
fn epl_firmware_uncertain_staging_or_trigger_does_not_replay() {
    epl_firmware_trace(Some(false));
    epl_firmware_trace(Some(true));
}

// None: all writes confirmed. Some(false): second page staging failed.
// Some(true): EPL staging complete, but the trigger receipt was lost.
fn epl_firmware_trace(failure: Option<bool>) {
    use openxcvr_cmis::ops::firmware::*;
    let mut f = admission_facts();
    f.capabilities.outcome = RangeOutcome::Bytes(vec![0x42, 7, 0, 0]);
    let mut q = review();
    q.backend_write_limit = 128;
    let first = [0x5a; 128];
    let tail = [0xa5; 17];
    let bytes = [&first[..], &tail].concat();
    let adv = firmware_features(0x10, 31);
    let ready = confirm_firmware_start(145, &adv, admission(&f, &q));
    assert_eq!(ready.next_offset(), 0);
    f.identity.operation = OperationId(11);
    q.writes
        .extend([range(128, 128, 0xa0), range(128, 17, 0xa1)]);
    let a = admission_at(&f, &q, 30);
    let mut block = ready.write_chunk(0, &bytes, a).unwrap();
    // kmod 4a68684a, cdb.c:663-721: lengths/checksum, LPL, EPL, arm,
    // then one two-byte CMDID write. Do not seed the reply header.
    // cdb.c:194-199,210-234,456-474: max_write_xfer is min(8*(7+1),128);
    // split at that limit and on page boundaries (single-xfer backend here).
    let expected_writes = [
        range(130, 4, 0x9f),
        range(136, 4, 0x9f),
        range(128, 64, 0xa0),
        range(192, 64, 0xa0),
        range(128, 17, 0xa1),
        range(128, 2, 0x9f),
    ];
    let mut script = vec![
        Read(0, 37, &[1]),
        Select(0x9f),
        // cdb.c:119-151: ~sum(opcode, EPL length, LPL length, LPL only).
        Write(130, &[0, 145, 4, 0x65]),
        Write(136, &[0; 4]),
        Select(0xa0),
        EplWrite(0xa0, 128, &first[..64], true),
        EplWrite(0xa0, 192, &first[64..], true),
        Select(0xa1),
        EplWrite(0xa1, 128, &tail, failure != Some(false)),
    ];
    if failure != Some(false) {
        script.extend([
            Select(0x9f),
            Read(0, 8, &[0xc0]),
            Read(0, 37, &[1]), // Managed reducer's final idle recheck.
            if failure.is_none() {
                Write(128, &[1, 4])
            } else {
                UnconfirmedWrite(128, &[1, 4])
            },
        ]);
        if failure.is_none() {
            script.extend([
                Read(0, 8, &[0x40]),
                Read(0, 37, &[1]),
                Select(0x9f),
                Read(0x9f, 134, &[0, 0]), // Managed reply validation.
            ]);
        }
    }
    let effects = trace(|e, l, t| block.step(e, l, t).unwrap(), a, &script);
    assert_eq!(
        block
            .exchange()
            .audit_description()
            .intended_writes
            .iter()
            .map(|w| w.range)
            .collect::<Vec<_>>(),
        expected_writes
    );
    let evidence = block.exchange().evidence();
    let writes: Vec<_> = evidence
        .issued
        .iter()
        .filter(|i| i.write_purpose.is_some())
        .collect();
    let count = if failure == Some(false) {
        5
    } else {
        expected_writes.len()
    };
    assert_eq!(
        writes.iter().map(|i| i.range).collect::<Vec<_>>(),
        expected_writes[..count]
    );
    assert!(writes.iter().all(|i| i.possibly_applied));
    assert_eq!(evidence.trigger_may_have_executed, failure != Some(false));
    match (failure, block.finish().unwrap()) {
        (None, ManagedFirmwareTransition::Ready(ready)) => {
            assert_eq!(ready.next_offset(), bytes.len() as u32);
            f.identity.operation = OperationId(12);
            let a = admission_at(&f, &q, 70);
            let mut cmd = ready.complete(a).unwrap();
            trace(
                |e, l, t| cmd.step(e, l, t).unwrap(),
                a,
                &command_trace(
                    &[1, 7],
                    &[0, 0, 0, 0xf7],
                    [],
                    true,
                    [Read(0x9f, 134, &[0, 0])],
                ),
            );
            assert!(matches!(
                cmd.finish().unwrap(),
                ManagedFirmwareTransition::Complete(DownloadOutcome {
                    chunks_written: 1,
                    total_bytes: 145
                })
            ));
        }
        (
            Some(trigger),
            ManagedFirmwareTransition::Uncertain {
                opcode: 0x0104,
                confirmed_body_bytes: 0,
                outcome,
            },
        ) => {
            if trigger {
                assert!(matches!(
                    *outcome,
                    CdbOutcome::AmbiguousAfterTrigger {
                        reason: CdbStopReason::Transport,
                        ..
                    }
                ));
                assert!(effects.iter().any(|e| matches!(
                    e,
                    CdbAction::Quarantine {
                        trigger_may_have_executed: true,
                        ..
                    }
                )));
            } else {
                assert!(matches!(
                    *outcome,
                    CdbOutcome::StoppedBeforeTrigger {
                        reason: CdbStopReason::Transport,
                        ..
                    }
                ));
            }
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn epl_firmware_requires_review_for_full_transfer_and_current_page_capacity() {
    use openxcvr_cmis::ops::firmware::ManagedFirmwareError;
    let mut f = admission_facts();
    f.capabilities.outcome = RangeOutcome::Bytes(vec![0x42, 15, 0, 0]);
    let mut next = f.clone();
    next.identity.operation = OperationId(11);
    let mut q = review();
    q.backend_write_limit = 96;
    q.writes
        .extend([range(128, 128, 0xa0), range(128, 16, 0xa1)]);
    let adv = firmware_features(0x10, 31);
    let block = [0; 145];
    let ready = || confirm_firmware_start(145, &adv, admission(&f, &review()));
    // Unlike legacy LPL, 0104h leaves bytes 134-135 untouched. Grant
    // only the actual request writes, independently of the reply read.
    q.writes[0] = range(128, 6, 0x9f);
    q.writes.push(range(136, 4, 0x9f));
    assert_eq!(
        ready()
            .write_chunk(0, &block, admission_at(&next, &q, 30))
            .err(),
        Some(ManagedFirmwareError::Cdb(CdbRefusal::Qualification))
    );
    q.writes[2].len = 17;
    q.backend_write_limit = 3;
    assert_eq!(
        ready()
            .write_chunk(0, &block, admission_at(&next, &q, 30))
            .err(),
        Some(ManagedFirmwareError::Cdb(CdbRefusal::Qualification))
    );
    q.backend_write_limit = 96;
    let cmd = ready()
        .write_chunk(0, &block, admission_at(&next, &q, 30))
        .unwrap();
    let writes = &cmd.exchange().audit_description().intended_writes;
    assert_eq!(
        writes[2..5].iter().map(|w| w.range).collect::<Vec<_>>(),
        [
            range(128, 96, 0xa0),
            range(224, 32, 0xa0),
            range(128, 17, 0xa1)
        ]
    );
    next.capabilities.outcome = RangeOutcome::Bytes(vec![0x41, 15, 0, 0]);
    assert_eq!(
        ready()
            .write_chunk(0, &block, admission_at(&next, &q, 30))
            .err(),
        Some(ManagedFirmwareError::Cdb(CdbRefusal::RequestNotAdmitted))
    );
}

#[test]
fn certificate_managed_checks_variable_reply_length_boundaries() {
    // CMIS 5.3 Table 9-52: two-byte ReturnStatus, echoed SegmentIndex,
    // then a variable-length certificate segment (up to 117 bytes).
    let (f, q) = (admission_facts(), review());
    let a = admission(&f, &q);
    let mut body = [3; 120];
    body[..3].copy_from_slice(&[0, 0, 2]);
    for (len, checksum, invalid) in [
        (2, 0, Some(CdbInvalidReply::Truncated)),
        (3, 0xfd, None),
        (50, 0x70, None),
        (120, 0x9e, None),
        (121, 0, Some(CdbInvalidReply::ReservedLength)),
    ] {
        let mut cmd = admit_cdb(
            CdbRequest {
                lpl: &[1, 2],
                ..request(0x0400)
            },
            a,
        )
        .unwrap();
        let header = [len, checksum];
        let mut reads = vec![Read(0x9f, 134, &header)];
        if invalid.is_none() {
            reads.extend(
                (136..=255)
                    .step_by(8)
                    .zip(body[..usize::from(len)].chunks(8))
                    .map(|(offset, bytes)| Read(0x9f, offset, bytes)),
            );
        }
        let effects = trace(
            |e, l, t| cmd.step(e, l, t).unwrap(),
            a,
            &command_trace(
                &[4, 0],
                &[0, 0, 2, 0xf6],
                [Write(136, &[1, 2])],
                true,
                reads,
            ),
        );
        assert_eq!(cmd.evidence().actual_reply_length, Some(len));
        if invalid.is_none() {
            assert!(effects.iter().all(|e| !matches!(e, CdbAction::Finish(_))));
            assert!(cmd.failure().is_none());
            assert_eq!(cmd.evidence().checksum_valid, Some(true));
            let Some(ManagedCdbReply::DeviceIdCertificate(reply)) = cmd.reply() else {
                panic!("expected certificate reply")
            };
            assert_eq!(reply.return_status, 0);
            assert_eq!(reply.segment_index, 2);
            assert_eq!(reply.certificate_segment, body[3..usize::from(len)]);
        } else {
            assert!(cmd.reply().is_none());
            assert!(matches!(
                cmd.failure(),
                Some(CdbOutcome::InvalidReply {
                    reason, ..
                }) if Some(*reason) == invalid
            ));
        }
    }
}
