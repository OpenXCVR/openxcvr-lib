// C++ linkage smoke across generated C headers: revision-checked pages, flat
// page decoders, enum projections, catalogs, and volatility tables.
// The library itself stays C-only; C++ is enabled only for this test target.
#include "openxcvr/openxcvr.h"
#include "enums/cmis_media_interface.h"
#include "fsm/cmis_module_state_machine.h"
#include "volatility/xcvr_volatility_tables.h"

#include <cstdio>
#include <cstring>

int main() {
    unsigned char buf[128];
    std::memset(buf, 0xFF, sizeof(buf));

    openxcvr_cmis_page01h_advertising_checked a{};
    if (openxcvr_decode_cmis_page01h_advertising_for_revision(
            0x53, buf, sizeof(buf), &a) != OPENXCVR_OK) {
        std::fprintf(stderr, "01h decode failed from C++\n");
        return 1;
    }
    if (a.cmis_rev_byte != 0x53 || !a.present.password_entry_supported ||
        a.values.password_entry_supported != 3) {
        std::fprintf(stderr, "01h C++ results wrong\n");
        return 1;
    }

    openxcvr_cmis_page11h_lane_status_checked s{};
    if (openxcvr_decode_cmis_page11h_lane_status_for_revision(
            0x30, buf, sizeof(buf), &s) != OPENXCVR_OK) {
        std::fprintf(stderr, "11h decode failed from C++\n");
        return 1;
    }
    if (!s.present.dp_state_host_lane || s.values.dp_state_host_lane[0] != 15 ||
        s.present.dp_init_pending_lane) {
        std::fprintf(stderr, "11h C++ results wrong\n");
        return 1;
    }

    /* Flat page decoder, enum projection, catalog symbol, and volatility lookup. */
    openxcvr_cmis_lower_memory lower{};
    if (openxcvr_decode_cmis_lower_memory(buf, sizeof(buf), &lower) != OPENXCVR_OK ||
        lower.sff8024_identifier != 0xFF) {
        std::fprintf(stderr, "lower memory decode failed from C++\n");
        return 1;
    }
    if (openxcvr_cmis_data_path_state_for_revision(0x54) == nullptr) {
        std::fprintf(stderr, "enum projection failed from C++\n");
        return 1;
    }
    if (openxcvr_cmis_media_interface_name(0xFF, 0xFF) != nullptr) {
        std::fprintf(stderr, "media interface unknown lookup failed from C++\n");
        return 1;
    }
    if (openxcvr_cmis_module_state_machine_for_rev_byte(0x54) == nullptr) {
        std::fprintf(stderr, "FSM table linkage failed from C++\n");
        return 1;
    }
    if (openxcvr_cmis_catalog.supported_rev_count < 7) {
        std::fprintf(stderr, "catalog linkage failed from C++\n");
        return 1;
    }
    if (!openxcvr_cmis_revision_byte_supported(0x54) || openxcvr_cmis_revision_byte_supported(0x55)) {
        std::fprintf(stderr, "CMIS revision admission helper failed from C++\n");
        return 1;
    }
    if (std::strcmp(openxcvr_sff8024_identifier_label(0x18), "qsfp_dd") != 0 ||
        std::strcmp(openxcvr_sff8024_extended_spec_compliance_label(0x02), "base_100g_sr4_or_25g_sr") != 0 ||
        std::strcmp(openxcvr_cmis_module_state_variant_name(0x03), "ModuleReady") != 0 ||
        openxcvr_cmis_module_state_variant_name(0x07) != nullptr) {
        std::fprintf(stderr, "enum label/variant helpers failed from C++\n");
        return 1;
    }
    if (openxcvr_cmis_vdm_observable_storage(0x02) != OPENXCVR_CMIS_VDM_STORAGE_I16 ||
        openxcvr_cmis_vdm_observable_storage(0x54) != OPENXCVR_CMIS_VDM_STORAGE_I16 ||
        openxcvr_cmis_vdm_observable_storage(0x09) != OPENXCVR_CMIS_VDM_STORAGE_F16 ||
        openxcvr_cmis_vdm_observable_storage(0x01) != OPENXCVR_CMIS_VDM_STORAGE_U16 ||
        openxcvr_cmis_tx_bias_scaling_multiplier(0) != 1 ||
        openxcvr_cmis_tx_bias_scaling_multiplier(1) != 2 ||
        openxcvr_cmis_tx_bias_scaling_multiplier(2) != 4 ||
        openxcvr_cmis_tx_bias_scaling_multiplier(3) != 0) {
        std::fprintf(stderr, "CMIS VDM/Tx-bias scaling helpers failed from C++\n");
        return 1;
    }
    if (openxcvr_cmis_family_metadata.has_compliance_field != 0 ||
        openxcvr_sff8636_family_metadata.has_compliance_field != 1 ||
        openxcvr_sff8472_family_metadata.has_compliance_field != 1) {
        std::fprintf(stderr, "family metadata linkage failed from C++\n");
        return 1;
    }
    uint8_t entry = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 0);
    if (OPENXCVR_VOL_CLASS(entry) != OPENXCVR_VOL_IDENTITY || !OPENXCVR_VOL_READ_SAFE(entry)) {
        std::fprintf(stderr, "volatility lookup failed from C++\n");
        return 1;
    }
    if (openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 14, 4) == nullptr) {
        std::fprintf(stderr, "volatility DOM window lookup failed from C++\n");
        return 1;
    }

    std::puts("C++ linkage: checked pages, flat decoders, enum projections, catalog, and volatility passed");
    return 0;
}
