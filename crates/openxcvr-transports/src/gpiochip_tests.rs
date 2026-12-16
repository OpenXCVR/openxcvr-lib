use super::*;
use openxcvr_core::transports::linux_gpio::{
    ATTR_DEBOUNCE, ATTR_FLAGS, ATTR_OUTPUT_VALUES, EVENT_FALLING_EDGE, EVENT_RISING_EDGE,
    FLAG_ACTIVE_LOW, FLAG_BIAS_PULL_UP, FLAG_OPEN_DRAIN, FLAG_USED,
};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::{symlink, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "openxcvr-gpiochip-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create gpiochip fixture: {e}"),
            }
        }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fake_chip(dir: &TestDir) -> GpioChip {
    let node = dir.0.join("node");
    fs::write(&node, []).unwrap();
    GpioChip::open_verified(node, |_| Ok(())).unwrap()
}

#[test]
fn verified_open_rejects_symlinks_and_uses_the_verified_descriptor_after_path_swap() {
    let dir = TestDir::new();
    let node = dir.0.join("node");
    let alias = dir.0.join("alias");
    let saved = dir.0.join("original");
    fs::write(&node, []).unwrap();
    symlink(&node, &alias).unwrap();
    let error = GpioChip::open_verified(&alias, |_| panic!("verify on symlink")).unwrap_err();
    assert!(error
        .detail
        .contains(&io::Error::from_raw_os_error(libc::ELOOP).to_string()));

    let error = GpioChip::open_verified(&node, |_| {
        Err(Error::new(ErrorKind::Invalid, "refused by verifier"))
    })
    .unwrap_err();
    assert_eq!(error, Error::new(ErrorKind::Invalid, "refused by verifier"));

    let expected = fs::metadata(&node).unwrap();
    let chip = GpioChip::open_verified(&node, |meta| {
        assert_eq!((meta.dev(), meta.ino()), (expected.dev(), expected.ino()));
        fs::rename(&node, &saved).unwrap();
        fs::write(&node, []).unwrap();
        Ok(())
    })
    .expect("no ioctl on a regular file at open");
    assert_ne!(fs::metadata(&node).unwrap().ino(), expected.ino());
    assert_eq!(chip.metadata().unwrap().ino(), expected.ino());
    chip.chip_info_with(|fd, op| {
        assert!(matches!(op, Command::ChipInfo(_)));
        assert_eq!(chip.file.as_raw_fd(), fd.as_raw_fd());
        // SAFETY: fd is borrowed and F_GETFD takes no third argument.
        let fd_flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
        assert!(fd_flags >= 0 && fd_flags & libc::FD_CLOEXEC != 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn chip_and_line_info_use_the_chip_fd_and_kernel_offsets() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let info = chip
        .chip_info_with(|fd, command| {
            assert_eq!(fd.as_raw_fd(), chip.file.as_raw_fd());
            let Command::ChipInfo(info) = command else {
                panic!("not chip info");
            };
            assert_eq!(info.lines, 0);
            info.name[..10].copy_from_slice(b"gpiochip0\0");
            info.lines = 9;
            Ok(())
        })
        .unwrap();
    assert_eq!(&info.name[..10], b"gpiochip0\0");
    assert_eq!(info.lines, 9);
    let info = chip
        .line_info_with(7, |fd, command| {
            assert_eq!(fd.as_raw_fd(), chip.file.as_raw_fd());
            let Command::LineInfo(info) = command else {
                panic!("not line info");
            };
            assert_eq!(info.offset, 7);
            assert_eq!(info.padding, [0; 4]);
            info.flags = FLAG_USED | FLAG_INPUT;
            Ok(())
        })
        .unwrap();
    assert_eq!(info.flags, FLAG_USED | FLAG_INPUT);
}

#[test]
fn request_returns_owned_fd_and_values_operate_on_request_indices() {
    let _guard = crate::test_guard();
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let (end, mut peer) = UnixStream::pair().unwrap();
    peer.set_nonblocking(true).unwrap();
    let mut config = LineConfig {
        flags: FLAG_INPUT
            | FLAG_ACTIVE_LOW
            | FLAG_BIAS_PULL_UP
            | FLAG_EDGE_RISING
            | FLAG_EDGE_FALLING,
        num_attrs: 2,
        ..LineConfig::default()
    };
    config.attrs[0].attr.id = ATTR_FLAGS;
    config.attrs[0].attr.value = FLAG_OUTPUT | FLAG_OPEN_DRAIN;
    config.attrs[0].mask = 0b10;
    config.attrs[1].attr.id = ATTR_OUTPUT_VALUES;
    config.attrs[1].attr.value = 0b10;
    config.attrs[1].mask = 0b10;
    let request = chip
        .request_lines_with(&[7, 2], c"xcvr", config, |fd, command| {
            assert_eq!(fd.as_raw_fd(), chip.file.as_raw_fd());
            let Command::Request(args) = command else {
                panic!("not a line request");
            };
            assert_eq!(args.num_lines, 2);
            assert_eq!(&args.offsets[..2], &[7, 2]);
            assert_eq!(&args.offsets[2..], &[0; 62]);
            assert_eq!(&args.consumer[..5], b"xcvr\0");
            assert_eq!(&args.consumer[5..], &[0; 27]);
            assert_eq!(args.config, config);
            assert_eq!(args.padding, [0; 5]);
            assert_eq!(args.event_buffer_size, 0);
            assert_eq!(args.fd, -1);
            args.fd = end.into_raw_fd();
            Ok(())
        })
        .unwrap();
    drop(chip);
    assert_eq!(
        peer.read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        request
            .get_values_with(0b10, |fd, command| {
                assert_eq!(fd.as_raw_fd(), request.as_fd().as_raw_fd());
                let Command::GetValues(values) = command else {
                    panic!("not get values");
                };
                assert_eq!((values.mask, values.bits), (0b10, 0));
                values.bits = !0;
                Ok(())
            })
            .unwrap(),
        0b10
    );
    request
        .set_values_with(0b10, 0b11, |fd, command| {
            assert_eq!(fd.as_raw_fd(), request.as_fd().as_raw_fd());
            let Command::SetValues(values) = command else {
                panic!("not set values");
            };
            assert_eq!((values.mask, values.bits), (0b10, 0b10));
            Ok(())
        })
        .unwrap();
    let err = request
        .set_values_with(0b10, 0, |_, _| Err(io::Error::from_raw_os_error(libc::EIO)))
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Io);
    assert!(err.write_may_have_applied);
    for mask in [0, 1 << 7] {
        let err = request
            .get_values_with(mask, |_, _| panic!("invalid mask was submitted"))
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Invalid);
        assert!(!err.write_may_have_applied);
    }
    drop(request);
    assert_eq!(
        peer.read(&mut [0]).unwrap(),
        0,
        "request drop closes the fd"
    );
}

#[test]
fn request_busy_is_definitive_for_a_single_line_without_effective_edge_detection() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let output = LineConfig {
        flags: FLAG_OUTPUT,
        ..LineConfig::default()
    };
    let mut input_override = LineConfig {
        flags: FLAG_INPUT | FLAG_EDGE_RISING,
        num_attrs: 1,
        ..LineConfig::default()
    };
    input_override.attrs[0].attr.id = ATTR_FLAGS;
    input_override.attrs[0].attr.value = FLAG_INPUT;
    input_override.attrs[0].mask = 1;
    for config in [output, input_override] {
        let error = chip
            .request_lines_with(&[2], c"other", config, |_, _| {
                Err(io::Error::from_raw_os_error(libc::EBUSY))
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert!(!error.write_may_have_applied);
        assert!(error.is_retryable());
    }
}

#[test]
fn request_busy_is_uncertain_for_a_single_line_with_effective_edge_detection() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let rising = LineConfig {
        flags: FLAG_INPUT | FLAG_EDGE_RISING,
        ..LineConfig::default()
    };
    let mut falling_override = LineConfig {
        flags: FLAG_INPUT,
        num_attrs: 2,
        ..LineConfig::default()
    };
    // Linux 6.12.28 gpiolib-cdev.c:1237–1249 uses the first matching flags
    // attribute, even if another one has the same mask.
    for (attr, flags) in falling_override
        .attrs
        .iter_mut()
        .zip([FLAG_INPUT | FLAG_EDGE_FALLING, FLAG_INPUT])
    {
        attr.attr.id = ATTR_FLAGS;
        attr.attr.value = flags;
        attr.mask = 1;
    }
    for (case, config) in [
        ("default rising", rising),
        ("falling override", falling_override),
    ] {
        let error = chip
            .request_lines_with(&[2], c"other", config, |_, _| {
                Err(io::Error::from_raw_os_error(libc::EBUSY))
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert!(error.write_may_have_applied, "{case}");
        assert!(!error.is_retryable());
    }
}

#[test]
fn request_busy_respects_effective_debounce_on_a_single_input() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    // Linux 6.12.28 gpiolib-cdev.c:1102–1114 uses the first matching
    // debounce period; software debounce can request an IRQ (1052–1073).
    for (attrs, uncertain) in [
        (&[(1, 50u32)][..], true),
        (&[(1, 50), (1, 0)][..], true),
        (&[(1, 0), (1, 50)][..], false),
        (&[(0b10, 50)][..], false),
    ] {
        let mut config = LineConfig {
            flags: FLAG_INPUT,
            num_attrs: attrs.len() as u32,
            ..LineConfig::default()
        };
        for (attr, &(mask, period)) in config.attrs.iter_mut().zip(attrs) {
            let mut value = [0; 8];
            value[..4].copy_from_slice(&period.to_ne_bytes());
            attr.attr.id = ATTR_DEBOUNCE;
            attr.attr.value = u64::from_ne_bytes(value);
            attr.mask = mask;
        }
        let error = chip
            .request_lines_with(&[2], c"other", config, |_, _| {
                Err(io::Error::from_raw_os_error(libc::EBUSY))
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert_eq!(error.write_may_have_applied, uncertain, "{attrs:?}");
        assert_eq!(error.is_retryable(), !uncertain, "{attrs:?}");
    }
}

#[test]
fn request_busy_is_uncertain_with_an_earlier_output() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let mut config = LineConfig {
        num_attrs: 1,
        ..LineConfig::default()
    };
    config.attrs[0].attr.id = ATTR_FLAGS;
    config.attrs[0].attr.value = FLAG_OUTPUT;
    config.attrs[0].mask = 0b01;
    let error = chip
        .request_lines_with(&[2, 7], c"other", config, |_, _| {
            Err(io::Error::from_raw_os_error(libc::EBUSY))
        })
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    assert!(error.write_may_have_applied);
    assert!(!error.is_retryable());
}

#[test]
fn request_errors_are_definitive_when_no_requested_line_configures_direction() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let mut config = LineConfig {
        flags: FLAG_OUTPUT,
        num_attrs: 3,
        ..LineConfig::default()
    };
    // Linux 6.12.28 gpiolib-cdev.c:1237–1249 picks the first matching flags
    // attribute and :1337–1347 validates only requested indices. The second
    // override has only an out-of-range bit, and the third loses to the first.
    for (attr, (mask, flags)) in
        config
            .attrs
            .iter_mut()
            .zip([(0b11, 0), (0b100, FLAG_INPUT), (0b10, FLAG_OUTPUT)])
    {
        attr.attr.id = ATTR_FLAGS;
        attr.attr.value = flags;
        attr.mask = mask;
    }
    // Linux 6.12.28 gpiolib-cdev.c:1813–1833 permits requesting lines as-is.
    // Bias without a direction is different: validation rejects it (1308–1311).
    for (flags, errno, kind, retryable) in [
        (0, libc::EBUSY, ErrorKind::Busy, true),
        (FLAG_BIAS_PULL_UP, libc::EINVAL, ErrorKind::Invalid, false),
    ] {
        config.attrs[0].attr.value = flags;
        let error = chip
            .request_lines_with(&[2, 7], c"other", config, |_, _| {
                Err(io::Error::from_raw_os_error(errno))
            })
            .unwrap_err();
        assert_eq!(error.kind, kind);
        assert!(!error.write_may_have_applied);
        assert_eq!(error.is_retryable(), retryable);
    }
}

#[test]
fn request_einval_is_invalid_but_can_follow_direction_configuration() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    for (offsets, flags, uncertain) in [
        (&[2, u32::MAX][..], FLAG_OUTPUT, true),
        (&[2][..], FLAG_INPUT, true),
        (&[2, u32::MAX][..], 0, false),
    ] {
        let config = LineConfig {
            flags,
            ..LineConfig::default()
        };
        let error = chip
            .request_lines_with(offsets, c"other", config, |_, _| {
                Err(io::Error::from_raw_os_error(libc::EINVAL))
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid);
        assert_eq!(error.write_may_have_applied, uncertain);
        assert!(!error.is_retryable());
    }
}

#[test]
fn invalid_requests_never_reach_ioctl_and_success_without_fd_is_refused() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let config = LineConfig {
        flags: FLAG_INPUT,
        ..LineConfig::default()
    };
    let error = chip
        .request_lines_with(&[2], c"other", config, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(
        error.kind,
        ErrorKind::Protocol,
        "success without a request fd is not evidence"
    );

    let invalid_config = LineConfig {
        num_attrs: 11,
        ..config
    };
    for (offsets, label, config) in [
        (&[][..], c"other", config),
        (&[2, 2][..], c"other", config),
        (&[0; 65][..], c"other", config),
        (&[2][..], c"01234567890123456789012345678901", config),
        (&[2][..], c"other", invalid_config),
    ] {
        let error = chip
            .request_lines_with(offsets, label, config, |_, _| {
                panic!("invalid request submitted")
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid);
        assert!(!error.write_may_have_applied);
    }
}

#[test]
fn event_read_retries_eintr_and_returns_the_next_record() {
    let (end, _peer) = UnixStream::pair().unwrap();
    let request = LineRequest {
        fd: end.into(),
        mask: 1,
    };
    let mut calls = 0;
    let event = request
        .read_event_with(|fd, event| {
            assert_eq!(fd.as_raw_fd(), request.as_fd().as_raw_fd());
            calls += 1;
            match calls {
                1 | 2 => Err(io::Error::from_raw_os_error(libc::EINTR)),
                3 => {
                    event.id = EVENT_FALLING_EDGE;
                    event.offset = 7;
                    Ok(size_of::<LineEvent>())
                }
                _ => panic!("read retried after success"),
            }
        })
        .unwrap();
    assert_eq!(calls, 3);
    assert_eq!((event.id, event.offset), (EVENT_FALLING_EDGE, 7));
}

#[test]
fn event_read_delivers_one_native_record_and_rejects_short_reads() {
    let dir = TestDir::new();
    let chip = fake_chip(&dir);
    let (end, mut peer) = UnixStream::pair().unwrap();
    let request = chip
        .request_lines_with(
            &[7],
            c"present",
            LineConfig {
                flags: FLAG_INPUT | FLAG_EDGE_RISING | FLAG_EDGE_FALLING,
                ..LineConfig::default()
            },
            |_, command| {
                let Command::Request(args) = command else {
                    panic!("not a line request");
                };
                args.fd = end.into_raw_fd();
                Ok(())
            },
        )
        .unwrap();

    for id in [EVENT_RISING_EDGE, EVENT_FALLING_EDGE] {
        let mut bytes = [0; 48];
        bytes[..8].copy_from_slice(&42u64.to_ne_bytes());
        for (slot, value) in bytes[8..24].chunks_exact_mut(4).zip([id, 7, 3, 2]) {
            slot.copy_from_slice(&value.to_ne_bytes());
        }
        peer.write_all(&bytes).unwrap();
    }
    for id in [EVENT_RISING_EDGE, EVENT_FALLING_EDGE] {
        let event = request.read_event().unwrap();
        assert_eq!(
            (
                event.timestamp_ns,
                event.id,
                event.offset,
                event.seqno,
                event.line_seqno
            ),
            (42, id, 7, 3, 2)
        );
    }
    peer.write_all(&[0; 47]).unwrap();
    drop(peer);
    for _ in 0..2 {
        let err = request.read_event().unwrap_err();
        assert_eq!(err.kind, ErrorKind::ShortTransfer);
        assert!(!err.write_may_have_applied);
    }
}
