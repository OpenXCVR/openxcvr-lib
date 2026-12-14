use std::{error::Error, fmt};

use openxcvr_core::{error::ModuleError, transport::I2C_ADDR_MODULE};

use crate::module::CmisTransport;

const PAGE_04H: u8 = 0x04;
const PAGE_12H: u8 = 0x12;
// Page 04h is read-only capability advertisement: GridSupported<rate> flags
// live in byte 128 (CMIS 5.3 § 8.7); the writable controls are per-lane on
// Page 12h.
const CAPABILITY_OFFSET: u8 = 128;
const GRID_OFFSET: u8 = 128;
const CHANNEL_OFFSET: u8 = 136;
const FINE_TUNING_OFFSET: u8 = 152;
const CURRENT_FREQUENCY_OFFSET: u8 = 168;
const MEDIA_LANES: u8 = 8;

/// The tunable laser's channel grid spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GridSpacing {
    /// 100 GHz spacing.
    Ghz100,
    /// 50 GHz spacing.
    Ghz50,
    /// 75 GHz spacing.
    Ghz75,
    /// 3.125 GHz spacing.
    Ghz3p125,
    /// 6.25 GHz spacing.
    Ghz6p25,
    /// 12.5 GHz spacing.
    Ghz12p5,
    /// 25 GHz spacing.
    Ghz25,
    /// 33 GHz spacing.
    Ghz33,
}

/// Why a tunable-laser operation failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum TunableLaserError {
    /// The transport read or write failed; the original `ModuleError` is
    /// preserved as the error source instead of being flattened to text.
    Transport(ModuleError),
    /// The requested frequency is outside the supported input range.
    InvalidFrequency,
    /// The requested channel number is outside the signed 16-bit range.
    InvalidChannel,
    /// The requested media lane is outside 1..=8.
    InvalidLane(u8),
}

impl fmt::Display for TunableLaserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "tunable laser transport error: {err}"),
            Self::InvalidFrequency => write!(f, "tunable laser frequency is out of range"),
            Self::InvalidChannel => write!(f, "tunable laser channel is out of range"),
            Self::InvalidLane(lane) => write!(f, "invalid tunable laser media lane {lane}"),
        }
    }
}

impl Error for TunableLaserError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Transport(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ModuleError> for TunableLaserError {
    fn from(err: ModuleError) -> Self {
        Self::Transport(err)
    }
}

/// Retune media lane 1 to a frequency on the advertised grid (THz).
pub fn set_frequency<T: CmisTransport>(
    transport: &mut T,
    grid: GridSpacing,
    freq_thz: f64,
) -> Result<(), TunableLaserError> {
    set_frequency_lane(transport, 1, grid, freq_thz)
}

/// Retune one media lane (`1..=8`) to a frequency on the advertised grid (THz).
pub fn set_frequency_lane<T: CmisTransport>(
    transport: &mut T,
    lane: u8,
    grid: GridSpacing,
    freq_thz: f64,
) -> Result<(), TunableLaserError> {
    let index = lane_index(lane)?;
    if !(186.0..=201.0).contains(&freq_thz) {
        return Err(TunableLaserError::InvalidFrequency);
    }

    let step_ghz = grid.step_ghz();
    let channel = (((freq_thz - 193.1) * 1000.0) / step_ghz).round() as i32;
    if !(i16::MIN as i32..=i16::MAX as i32).contains(&channel) {
        return Err(TunableLaserError::InvalidChannel);
    }

    let channel = channel as i16;
    let grid_offset = GRID_OFFSET + index;
    let mut existing = [0u8; 1];
    transport.read(I2C_ADDR_MODULE, PAGE_12H, 0, grid_offset, &mut existing)?;
    transport.write(
        I2C_ADDR_MODULE,
        PAGE_12H,
        0,
        grid_offset,
        &[(existing[0] & 0x0F) | (grid.code() << 4)],
    )?;
    transport.write(
        I2C_ADDR_MODULE,
        PAGE_12H,
        0,
        CHANNEL_OFFSET + 2 * index,
        &channel.to_be_bytes(),
    )?;
    transport.write(
        I2C_ADDR_MODULE,
        PAGE_12H,
        0,
        FINE_TUNING_OFFSET + 2 * index,
        &[0, 0],
    )?;

    Ok(())
}

/// Read the current laser frequency (THz) for media lane 1.
pub fn current_frequency<T: CmisTransport>(transport: &mut T) -> Result<f64, TunableLaserError> {
    current_frequency_lane(transport, 1)
}

/// Read the current laser frequency (THz) for one media lane (`1..=8`).
pub fn current_frequency_lane<T: CmisTransport>(
    transport: &mut T,
    lane: u8,
) -> Result<f64, TunableLaserError> {
    let index = lane_index(lane)?;
    let mut frequency = [0u8; 4];
    transport.read(
        I2C_ADDR_MODULE,
        PAGE_12H,
        0,
        CURRENT_FREQUENCY_OFFSET + 4 * index,
        &mut frequency,
    )?;
    Ok(u32::from_be_bytes(frequency) as f64 / 1_000_000.0)
}

/// Read the grid spacings the module advertises (Page 04h byte 128).
pub fn supported_grids<T: CmisTransport>(
    transport: &mut T,
) -> Result<Vec<GridSpacing>, TunableLaserError> {
    let mut capability = [0u8; 1];
    transport.read(
        I2C_ADDR_MODULE,
        PAGE_04H,
        0,
        CAPABILITY_OFFSET,
        &mut capability,
    )?;

    // Preserve the order of the three previously exposed grids. For these
    // eight grids, Page 04h byte 128 bit positions equal the Page 12h codes.
    Ok([
        GridSpacing::Ghz100,
        GridSpacing::Ghz50,
        GridSpacing::Ghz75,
        GridSpacing::Ghz3p125,
        GridSpacing::Ghz6p25,
        GridSpacing::Ghz12p5,
        GridSpacing::Ghz25,
        GridSpacing::Ghz33,
    ]
    .into_iter()
    .filter(|grid| capability[0] & (1 << grid.code()) != 0)
    .collect())
}

fn lane_index(lane: u8) -> Result<u8, TunableLaserError> {
    if (1..=MEDIA_LANES).contains(&lane) {
        Ok(lane - 1)
    } else {
        Err(TunableLaserError::InvalidLane(lane))
    }
}

impl GridSpacing {
    fn code(self) -> u8 {
        // grid_spacing_tx in schemas/cmis/fields/page-12h-tunable-laser-part-01.yaml.
        match self {
            Self::Ghz3p125 => 0x00,
            Self::Ghz6p25 => 0x01,
            Self::Ghz12p5 => 0x02,
            Self::Ghz25 => 0x03,
            Self::Ghz50 => 0x04,
            Self::Ghz100 => 0x05,
            Self::Ghz33 => 0x06,
            Self::Ghz75 => 0x07,
        }
    }

    fn step_ghz(self) -> f64 {
        match self {
            Self::Ghz100 => 100.0,
            Self::Ghz50 => 50.0,
            Self::Ghz75 => 75.0,
            Self::Ghz3p125 => 3.125,
            Self::Ghz6p25 => 6.25,
            Self::Ghz12p5 => 12.5,
            Self::Ghz25 => 25.0,
            Self::Ghz33 => 33.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openxcvr_core::{
        error::ModuleError,
        transport::{Transport, I2C_ADDR_MODULE},
    };

    struct MockTransport {
        page_04h: [u8; 256],
        page_12h: [u8; 256],
    }

    impl Default for MockTransport {
        fn default() -> Self {
            Self {
                page_04h: [0u8; 256],
                page_12h: [0u8; 256],
            }
        }
    }

    impl Transport for MockTransport {
        fn read(
            &mut self,
            slave_addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            buf: &mut [u8],
        ) -> Result<(), ModuleError> {
            assert_eq!(slave_addr, I2C_ADDR_MODULE);
            assert_eq!(bank, 0);
            let start = offset as usize;
            let source = if page == PAGE_04H {
                &self.page_04h
            } else {
                assert_eq!(page, PAGE_12H);
                &self.page_12h
            };
            buf.copy_from_slice(&source[start..start + buf.len()]);
            Ok(())
        }

        fn write(
            &mut self,
            slave_addr: u8,
            page: u8,
            bank: u8,
            offset: u8,
            data: &[u8],
        ) -> Result<(), ModuleError> {
            assert_eq!(slave_addr, I2C_ADDR_MODULE);
            assert_eq!(page, PAGE_12H);
            assert_eq!(bank, 0);

            let start = offset as usize;
            self.page_12h[start..start + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn probe(&mut self) -> Result<(), ModuleError> {
            Ok(())
        }
    }

    impl CmisTransport for MockTransport {}

    #[test]
    fn test_set_frequency_100g_grid_writes_channel() {
        let mut transport = MockTransport::default();

        set_frequency(&mut transport, GridSpacing::Ghz100, 193.2).unwrap();

        assert_eq!(transport.page_12h[128], 0x50);
        // schemas/cmis/fields/page-12h-tunable-laser-part-01.yaml:
        // channel_number_tx is a signed 16-bit offset from 193.1 THz.
        assert_eq!(&transport.page_12h[136..138], &[0x00, 0x01]);
        assert_eq!(&transport.page_12h[152..154], &[0, 0]);
    }

    #[test]
    fn test_set_frequency_writes_zero_and_negative_channels() {
        let mut transport = MockTransport::default();
        for (freq_thz, channel) in [(193.1, 0i16), (191.5, -16i16)] {
            set_frequency(&mut transport, GridSpacing::Ghz100, freq_thz).unwrap();
            assert_eq!(&transport.page_12h[136..138], &channel.to_be_bytes());
        }
    }

    #[test]
    fn test_set_frequency_preserves_grid_control_low_nibble() {
        let mut transport = MockTransport::default();
        transport.page_12h[128] = 0xAF;
        set_frequency(&mut transport, GridSpacing::Ghz100, 193.2).unwrap();
        assert_eq!(transport.page_12h[128], 0x5F);
    }

    #[test]
    fn test_set_frequency_rejects_out_of_range() {
        let mut transport = MockTransport::default();

        assert!(matches!(
            set_frequency(&mut transport, GridSpacing::Ghz100, 185.9),
            Err(TunableLaserError::InvalidFrequency)
        ));
    }

    #[test]
    fn test_supported_grids_reads_page_04h_capability_byte() {
        let mut transport = MockTransport::default();
        assert!(supported_grids(&mut transport).unwrap().is_empty());
        for (bit, grid, step_ghz) in [
            (0, GridSpacing::Ghz3p125, 3.125),
            (1, GridSpacing::Ghz6p25, 6.25),
            (2, GridSpacing::Ghz12p5, 12.5),
            (3, GridSpacing::Ghz25, 25.0),
            (4, GridSpacing::Ghz50, 50.0),
            (5, GridSpacing::Ghz100, 100.0),
            (6, GridSpacing::Ghz33, 33.0),
            (7, GridSpacing::Ghz75, 75.0),
        ] {
            transport.page_04h[128] = 1 << bit;
            assert_eq!(supported_grids(&mut transport).unwrap(), [grid]);
            set_frequency(&mut transport, grid, 193.1 + 20.0 * step_ghz / 1000.0).unwrap();
            assert_eq!(transport.page_12h[128], bit << 4);
            assert_eq!(&transport.page_12h[136..138], &[0, 20]);
        }

        transport.page_04h[128] = 0xB0;
        assert_eq!(
            supported_grids(&mut transport).unwrap(),
            [GridSpacing::Ghz100, GridSpacing::Ghz50, GridSpacing::Ghz75]
        );
    }

    #[test]
    fn test_set_frequency_lane_writes_only_lane_8_controls() {
        let mut transport = MockTransport::default();
        transport.page_12h.fill(0xAB);
        set_frequency_lane(&mut transport, 8, GridSpacing::Ghz25, 193.05).unwrap();

        let mut expected = [0xAB; 256];
        expected[135] = 0x3B;
        expected[150..152].copy_from_slice(&(-2i16).to_be_bytes());
        expected[166..168].fill(0);
        assert_eq!(transport.page_12h, expected);
    }

    #[test]
    fn test_current_frequency_lane_reads_lane_8_telemetry() {
        let mut transport = MockTransport::default();
        transport.page_12h[196..200].copy_from_slice(&191_525_000u32.to_be_bytes());
        assert_eq!(current_frequency_lane(&mut transport, 8).unwrap(), 191.525);
    }

    #[test]
    fn test_lane_helpers_reject_invalid_lanes() {
        let mut transport = MockTransport::default();
        for lane in [0, 9, u8::MAX] {
            assert!(
                matches!(set_frequency_lane(&mut transport, lane, GridSpacing::Ghz100, 193.1),
                Err(TunableLaserError::InvalidLane(id)) if id == lane)
            );
            assert!(matches!(current_frequency_lane(&mut transport, lane),
                Err(TunableLaserError::InvalidLane(id)) if id == lane));
        }
    }

    #[test]
    fn test_current_frequency_reads_lane_1_telemetry() {
        let mut transport = MockTransport::default();
        transport.page_12h[168..172].copy_from_slice(&193_200_000u32.to_be_bytes());

        assert_eq!(current_frequency(&mut transport).unwrap(), 193.2);
    }
}
