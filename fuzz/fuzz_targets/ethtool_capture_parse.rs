//! Fuzz flat captures and saved `ethtool -m` hex dumps in memory via the capture dispatch path.
#![no_main]

use libfuzzer_sys::fuzz_target;
use openxcvr::xcvr::{open_bytes, open_unlabelled_bytes, Bytes, OpenOptions};

fuzz_target!(|data: &[u8]| {
    let options = OpenOptions::default();
    let _ = open_bytes(Bytes::Flat(data), options);

    // Supply banners in two modes so mutations reach the linear and paged
    // parsers without first guessing the headers. Also accept whole dumps.
    let (prefix, body) = match data.split_first() {
        Some((0, body)) => (&b"Offset\tValues\n------\t------\n"[..], body),
        Some((1, body)) => (&b"Page: "[..], body),
        _ => (&b""[..], data),
    };
    if prefix.is_empty() {
        let _ = open_unlabelled_bytes(body, options);
    } else {
        let mut buf = Vec::with_capacity(prefix.len() + body.len());
        buf.extend_from_slice(prefix);
        buf.extend_from_slice(body);
        let _ = open_unlabelled_bytes(&buf, options);
    }
});
