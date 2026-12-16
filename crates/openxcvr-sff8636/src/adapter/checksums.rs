use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_MODULE},
    types::{ChecksumEntry, ChecksumStatus},
};

use crate::generated::union::Sff8636Page00hUpperAdministrative;

pub(super) fn checksums(t: &mut dyn Transport) -> Result<ChecksumStatus, ModuleError> {
    // Read the exact contiguous checksum-covered span of Upper Page 00h
    // (flat offsets 128..224 = 96 bytes): CC_BASE sums 128..=190 (stored at
    // 191 / index 63), CC_EXT sums 192..=222 (stored at 223 / index 95).
    let mut page = [0u8; 128];
    t.read(I2C_ADDR_MODULE, 0x00, 0, 128, &mut page[..96])?;

    let cc_base_stored = page[63];
    let cc_ext_stored = page[95];
    Sff8636Page00hUpperAdministrative::recompute_checksums(&mut page);
    let cc_base_computed = page[63];
    let cc_ext_computed = page[95];

    Ok(ChecksumStatus {
        cc_base: Some(ChecksumEntry {
            stored: cc_base_stored,
            computed: cc_base_computed,
            valid: cc_base_stored == cc_base_computed,
        }),
        cc_ext: Some(ChecksumEntry {
            stored: cc_ext_stored,
            computed: cc_ext_computed,
            valid: cc_ext_stored == cc_ext_computed,
        }),
        cc_dmi: None,
    })
}
