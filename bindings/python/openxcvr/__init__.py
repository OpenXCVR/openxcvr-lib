from __future__ import annotations

from ._cmis import decode_cmis
from ._sff8472 import (
    decode_sff8472,
    decode_sff8472_lane_signal_flags,
    decode_sff8472_union_view,
    evaluate_sff8472_thresholds,
)
from ._sff8636 import (
    decode_sff8636,
    decode_sff8636_lane_signal_flags,
    decode_sff8636_union_view,
    evaluate_sff8636_thresholds,
)

# Checked page decoders use the generated revision and presence rules.
from ._generated.cmis_lower_memory_revision import CmisLowerMemoryChecked
from ._generated.cmis_page00h_administrative_revision import (
    CmisPage00hAdministrativeChecked,
)
from ._generated.cmis_page01h_advertising_revision import CmisPage01hAdvertisingChecked
from ._generated.cmis_page04h_laser_capabilities_revision import (
    CmisPage04hLaserCapabilitiesChecked,
)
from ._generated.cmis_page0_ch_module_management_revision import (
    CmisPage0ChModuleManagementChecked,
)
from ._generated.cmis_page0_dh_firmware_management_revision import (
    CmisPage0DhFirmwareManagementChecked,
)
from ._generated.cmis_page11h_lane_status_revision import CmisPage11hLaneStatusChecked
from ._generated.cmis_page12h_tunable_laser_revision import (
    CmisPage12hTunableLaserChecked,
)
from ._generated.cmis_page14h_diagnostics_results_revision import (
    CmisPage14hDiagnosticsResultsChecked,
)
from ._generated.cmis_page16h_network_path_revision import CmisPage16hNetworkPathChecked
from ._generated.cmis_page18h_control_set_extension_revision import (
    CmisPage18hControlSetExtensionChecked,
)
from ._generated.cmis_page19h_status_extension_revision import (
    CmisPage19hStatusExtensionChecked,
)
from ._generated.cmis_page1_ch_normalized_application_descriptors_revision import (
    CmisPage1ChNormalizedApplicationDescriptorsChecked,
)
from ._generated.cmis_page1_dh_host_lane_switching_revision import (
    CmisPage1DhHostLaneSwitchingChecked,
)
from ._generated.cmis_page20h_vdm_descriptors1_to64_revision import (
    CmisPage20hVdmDescriptors1To64Checked,
)
from ._generated.cmis_page21h_vdm_descriptors65_to128_revision import (
    CmisPage21hVdmDescriptors65To128Checked,
)
from ._generated.cmis_page22h_vdm_descriptors129_to192_revision import (
    CmisPage22hVdmDescriptors129To192Checked,
)
from ._generated.cmis_page23h_vdm_descriptors193_to256_revision import (
    CmisPage23hVdmDescriptors193To256Checked,
)
from ._generated.cmis_page24h_vdm_samples1_to64_revision import (
    CmisPage24hVdmSamples1To64Checked,
)
from ._generated.cmis_page25h_vdm_samples65_to128_revision import (
    CmisPage25hVdmSamples65To128Checked,
)
from ._generated.cmis_page26h_vdm_samples129_to192_revision import (
    CmisPage26hVdmSamples129To192Checked,
)
from ._generated.cmis_page27h_vdm_samples193_to256_revision import (
    CmisPage27hVdmSamples193To256Checked,
)
from ._generated.cmis_page28h_vdm_thresholds1_to16_revision import (
    CmisPage28hVdmThresholds1To16Checked,
)
from ._generated.cmis_page29h_vdm_thresholds17_to32_revision import (
    CmisPage29hVdmThresholds17To32Checked,
)
from ._generated.cmis_page2_ah_vdm_thresholds33_to48_revision import (
    CmisPage2AhVdmThresholds33To48Checked,
)
from ._generated.cmis_page2_bh_vdm_thresholds49_to64_revision import (
    CmisPage2BhVdmThresholds49To64Checked,
)
from ._generated.cmis_page2_ch_vdm_flags_revision import CmisPage2ChVdmFlagsChecked
from ._generated.cmis_page2_dh_vdm_masks_revision import CmisPage2DhVdmMasksChecked
from ._generated.cmis_page2_fh_vdm_advertisement_revision import (
    CmisPage2FhVdmAdvertisementChecked,
)
from ._generated.cmis_page60h_lane_datapath_management_extensions_revision import (
    CmisPage60hLaneDatapathManagementExtensionsChecked,
)
from ._generated.cmis_page61h_lane_datapath_monitoring_revision import (
    CmisPage61hLaneDatapathMonitoringChecked,
)
from ._generated.cmis_page62h_lane_supervision_thresholds_revision import (
    CmisPage62hLaneSupervisionThresholdsChecked,
)
from ._generated.cmis_page6_dh_media_lane_switching_revision import (
    CmisPage6DhMediaLaneSwitchingChecked,
)
from ._generated.cmis_page9_fh_cdb_message_revision import CmisPage9FhCdbMessageChecked
from ._generated.page_a0h_base_memory_revision import (
    page_a0h_base_memoryChecked as Sff8472PageA0hBaseMemoryChecked,
)
from ._generated.page_a2h_02h_tunability_rdt_rpm_revision import (
    page_a2h_02h_tunability_rdt_rpmChecked as Sff8472PageA2h02hTunabilityRdtRpmChecked,
)
from ._generated.page_a2h_03h_high_accuracy_timing_revision import (
    page_a2h_03h_high_accuracy_timingChecked as Sff8472PageA2h03hHighAccuracyTimingChecked,
)
from ._generated.page_a2h_diagnostics_base_revision import (
    page_a2h_diagnostics_baseChecked as Sff8472PageA2hDiagnosticsBaseChecked,
)
from ._generated.sff8636_lower_memory_revision import Sff8636LowerMemoryChecked
from ._generated.sff8636_page00h_upper_administrative_revision import (
    Sff8636Page00hUpperAdministrativeChecked,
)
from ._generated.sff8636_page03h_thresholds_and_controls_revision import (
    Sff8636Page03hThresholdsAndControlsChecked,
)
from ._generated.sff8636_page20h_pam4_monitoring1_revision import (
    Sff8636Page20hPam4Monitoring1Checked,
)
from ._generated.sff8636_page21h_pam4_monitoring2_revision import (
    Sff8636Page21hPam4Monitoring2Checked,
)
from ._generated.sff8636_page22h_high_accuracy_timing_revision import (
    Sff8636Page22hHighAccuracyTimingChecked,
)

# Submodule only. `unified` loads the native library inside an open, never at import.
from . import unified

__all__ = [
    "CmisLowerMemoryChecked",
    "CmisPage00hAdministrativeChecked",
    "CmisPage01hAdvertisingChecked",
    "CmisPage04hLaserCapabilitiesChecked",
    "CmisPage0ChModuleManagementChecked",
    "CmisPage0DhFirmwareManagementChecked",
    "CmisPage11hLaneStatusChecked",
    "CmisPage12hTunableLaserChecked",
    "CmisPage14hDiagnosticsResultsChecked",
    "CmisPage16hNetworkPathChecked",
    "CmisPage18hControlSetExtensionChecked",
    "CmisPage19hStatusExtensionChecked",
    "CmisPage1ChNormalizedApplicationDescriptorsChecked",
    "CmisPage1DhHostLaneSwitchingChecked",
    "CmisPage20hVdmDescriptors1To64Checked",
    "CmisPage21hVdmDescriptors65To128Checked",
    "CmisPage22hVdmDescriptors129To192Checked",
    "CmisPage23hVdmDescriptors193To256Checked",
    "CmisPage24hVdmSamples1To64Checked",
    "CmisPage25hVdmSamples65To128Checked",
    "CmisPage26hVdmSamples129To192Checked",
    "CmisPage27hVdmSamples193To256Checked",
    "CmisPage28hVdmThresholds1To16Checked",
    "CmisPage29hVdmThresholds17To32Checked",
    "CmisPage2AhVdmThresholds33To48Checked",
    "CmisPage2BhVdmThresholds49To64Checked",
    "CmisPage2ChVdmFlagsChecked",
    "CmisPage2DhVdmMasksChecked",
    "CmisPage2FhVdmAdvertisementChecked",
    "CmisPage60hLaneDatapathManagementExtensionsChecked",
    "CmisPage61hLaneDatapathMonitoringChecked",
    "CmisPage62hLaneSupervisionThresholdsChecked",
    "CmisPage6DhMediaLaneSwitchingChecked",
    "CmisPage9FhCdbMessageChecked",
    "Sff8472PageA0hBaseMemoryChecked",
    "Sff8472PageA2h02hTunabilityRdtRpmChecked",
    "Sff8472PageA2h03hHighAccuracyTimingChecked",
    "Sff8472PageA2hDiagnosticsBaseChecked",
    "Sff8636LowerMemoryChecked",
    "Sff8636Page00hUpperAdministrativeChecked",
    "Sff8636Page03hThresholdsAndControlsChecked",
    "Sff8636Page20hPam4Monitoring1Checked",
    "Sff8636Page21hPam4Monitoring2Checked",
    "Sff8636Page22hHighAccuracyTimingChecked",
    "decode_cmis",
    "decode_sff8472",
    "decode_sff8472_lane_signal_flags",
    "decode_sff8472_union_view",
    "decode_sff8636",
    "decode_sff8636_lane_signal_flags",
    "decode_sff8636_union_view",
    "evaluate_sff8472_thresholds",
    "evaluate_sff8636_thresholds",
    "unified",
]
