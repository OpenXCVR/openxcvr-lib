use openxcvr_core::{error::ModuleError, types::VendorInfo};

use super::{projection::Page00Common, CmisModule, CmisTransport};

impl<T: CmisTransport> CmisModule<T> {
    // Read exactly 128 bytes of upper Page 00h (Administrative) once.
    // Non-identity fields and acquisition collateral (bytes 223..255)
    // remain unqualified by this identity decode.
    fn read_page_00h(&self) -> Result<Page00Common, ModuleError> {
        self.read_projected(0x00, 128, |projection, buf| projection.page_00h(buf))
    }

    pub(super) fn read_vendor_info(&self) -> Result<VendorInfo, ModuleError> {
        let p = self.read_page_00h()?;
        let mut date_bytes = [0u8; 8];
        date_bytes[0..2].copy_from_slice(&p.date_code_year);
        date_bytes[2..4].copy_from_slice(&p.date_code_month);
        date_bytes[4..6].copy_from_slice(&p.date_code_day_of_month);
        date_bytes[6..8].copy_from_slice(&p.date_code_lot_code);
        Ok(VendorInfo {
            name: ascii_trim(&p.vendor_name),
            oui: p.vendor_oui,
            part_number: ascii_trim(&p.vendor_pn),
            rev: ascii_trim(&p.vendor_rev),
            serial_number: ascii_trim(&p.vendor_sn),
            date_code: ascii_trim(&date_bytes),
            // Byte 0 is not part of this read; see VendorInfo::identifier.
            identifier: None,
            // The ctx-detected revision is exposed via `detected_rev()`;
            // this construction site does not duplicate it (W1 cascade).
            spec_rev: None,
        })
    }

    pub(super) fn read_identifier(&self) -> Result<u8, ModuleError> {
        Ok(self.read_lower()?.sff8024_identifier.repr())
    }

    /// CMIS revision compliance byte (lower memory offset 1).
    /// High nibble = major version, low nibble = minor (e.g. 0x52 = CMIS 5.2).
    pub fn cmis_revision(&self) -> Result<u8, ModuleError> {
        Ok(self.read_lower()?.cmis_revision)
    }
}

fn ascii_trim(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != 0x00)
        .map(|i| i + 1)
        .unwrap_or(0);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
