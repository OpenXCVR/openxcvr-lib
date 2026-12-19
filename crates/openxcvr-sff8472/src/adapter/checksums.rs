use super::a2h::A2h;
use openxcvr_core::{
    error::ModuleError,
    transport::{Transport, I2C_ADDR_SFF8472_BASE},
    types::{ChecksumEntry, ChecksumStatus},
};

pub(super) fn checksums(t: &mut dyn Transport) -> Result<ChecksumStatus, ModuleError> {
    let mut a0 = [0u8; 96];
    t.read(I2C_ADDR_SFF8472_BASE, 0, 0, 0, &mut a0)?;

    let cc_base_computed = a0[0..63].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    let cc_ext_computed = a0[64..95].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));

    // A0h byte 92: DMI implemented (bit 6) and address change required
    // (bit 2). Do not read A2h unless direct diagnostics access is advertised.
    let cc_dmi = if let Some(mut access) = A2h::from_advertisement(t, a0[92]) {
        let mut a2 = [0u8; 96];
        access.read(0, &mut a2)?;
        let computed = a2[0..95].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        Some(ChecksumEntry {
            stored: a2[95],
            computed,
            valid: a2[95] == computed,
        })
    } else {
        None
    };

    Ok(ChecksumStatus {
        cc_base: Some(ChecksumEntry {
            stored: a0[63],
            computed: cc_base_computed,
            valid: a0[63] == cc_base_computed,
        }),
        cc_ext: Some(ChecksumEntry {
            stored: a0[95],
            computed: cc_ext_computed,
            valid: a0[95] == cc_ext_computed,
        }),
        cc_dmi,
    })
}
