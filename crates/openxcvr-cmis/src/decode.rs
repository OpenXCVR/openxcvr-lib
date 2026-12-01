/// Decode CMIS 5.3 F16, a decimal floating-point format encoded as
/// `m * 10^(s - 24)` with a 5-bit exponent `s` and 11-bit unsigned mantissa.
pub fn cmis_f16be(bytes: [u8; 2]) -> f32 {
    openxcvr_core::cmis_f16::CmisF16::from_be_bytes(bytes).to_f64() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_zero() {
        assert_eq!(cmis_f16be([0x00, 0x00]), 0.0);
    }

    #[test]
    fn decodes_unit_value() {
        assert_eq!(cmis_f16be([0xc0, 0x01]), 1.0);
    }

    #[test]
    fn decodes_decimal_scaled_value() {
        let decoded = cmis_f16be([0xab, 0xe8]);
        assert!((decoded - 1.0).abs() < 0.000_001);
    }

    #[test]
    fn decodes_exact_decimal_thresholds() {
        for (raw, expected) in [
            (0x1111u16, 273e-22_f32),
            (0x2222, 546e-20),
            (0x3333, 819e-18),
            (0x4444, 1092e-16),
        ] {
            assert_eq!(
                cmis_f16be(raw.to_be_bytes()).to_bits(),
                expected.to_bits(),
                "F16 code {raw:#06x}"
            );
        }
    }

    #[test]
    fn agrees_with_core_for_every_f16_code() {
        use openxcvr_core::cmis_f16::CmisF16;

        for raw in 0..=u16::MAX {
            let expected = CmisF16::from_raw(raw).to_f64() as f32;
            assert_eq!(
                cmis_f16be(raw.to_be_bytes()).to_bits(),
                expected.to_bits(),
                "F16 code {raw:#06x}"
            );
        }
    }
}
