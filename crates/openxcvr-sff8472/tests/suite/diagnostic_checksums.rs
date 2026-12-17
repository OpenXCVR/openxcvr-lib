use openxcvr_core::{
    error::ModuleError,
    module::Module,
    transport::{Transport, I2C_ADDR_SFF8472_BASE, I2C_ADDR_SFF8472_DIAG},
};
use openxcvr_sff8472::adapter::Sff8472Module;

struct Checksums(u8);

impl Transport for Checksums {
    fn read(
        &mut self,
        address: u8,
        _: u8,
        _: u8,
        offset: u8,
        buf: &mut [u8],
    ) -> Result<(), ModuleError> {
        let mut page = [0; 96];
        match address {
            I2C_ADDR_SFF8472_BASE => {
                page[92] = self.0;
                page[94] = 0x04;
            }
            I2C_ADDR_SFF8472_DIAG if self.0 == 0x40 => {
                page[0] = 0xab;
                page[95] = 0xab;
            }
            _ => panic!("unexpected diagnostics read without directly accessible DMI"),
        }
        let start = usize::from(offset);
        buf.copy_from_slice(&page[start..start + buf.len()]);
        Ok(())
    }

    fn write(&mut self, _: u8, _: u8, _: u8, _: u8, _: &[u8]) -> Result<(), ModuleError> {
        panic!("checksum validation must not write")
    }

    fn probe(&mut self) -> Result<(), ModuleError> {
        panic!("checksum validation must not probe")
    }
}

#[test]
fn cc_dmi_requires_implemented_directly_accessible_diagnostics() {
    for byte92 in [0, 0x04, 0x44, 0x40] {
        let module = Sff8472Module::open(Checksums(byte92)).unwrap();
        let status = module.checksums().unwrap();
        assert!(status.cc_base.unwrap().valid);
        assert_eq!(status.cc_ext.unwrap().computed, byte92 + 0x04);
        assert_eq!(
            status
                .cc_dmi
                .map(|entry| (entry.stored, entry.computed, entry.valid)),
            (byte92 == 0x40).then_some((0xab, 0xab, true))
        );
    }
}
