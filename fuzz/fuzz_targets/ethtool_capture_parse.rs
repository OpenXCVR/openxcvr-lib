//! Fuzz flat captures and saved `ethtool -m` hex dumps via the public opens.
#![no_main]

use libfuzzer_sys::fuzz_target;
use openxcvr::xcvr::{open_bytes, open_path, Bytes, OpenOptions};
use std::io::Write;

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
    let mut file = tempfile::NamedTempFile::new().expect("create capture file");
    file.write_all(prefix).expect("write capture prefix");
    file.write_all(body).expect("write capture bytes");
    let _ = open_path(file.path(), options);
});
