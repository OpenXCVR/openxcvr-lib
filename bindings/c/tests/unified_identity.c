/* Independent oracles: tests/golden/{sff-8472,sff-8636,cmis}/<stem>.json
 * identity and module.identifier, not unified results. The SFP golden omits
 * vendor_rev; its A0h bytes 56..59 are "A   ", independently inspected here.
 * Revisions come from the capture's reported byte, not golden metadata:
 * SFP A0h[94]=3 (10.2); QSFP lower[1]=7 (2.5); OSFP lower[1]=0x53 (5.3).
 */
#include <openxcvr/unified.h>
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct fixture {
    const char *stem, *vendor, *oui, *pn, *rev, *sn, *form, *connector;
    int family, form_code, reported, major, minor, year, month, day, connector_code;
};
/* Connector bytes, read from the captures and named by SFF-8024 4.14 Table 4-3:
 * SFP A0h[2]=0x07 LC; QSFP flat[130]=0x0C MPO 1x12; OSFP flat[203]=0x07 LC. */
static const struct fixture fixtures[] = {
    {"sff-8472/finisar-ftlx8571d3bcl-mup0wb0", "FINISAR CORP.", "00:90:65", "FTLX8571D3BCL", "A", "MUP0WB0", "sfp_sff8472", "lc", 3, 2, 3, 10, 2, 2016, 1, 7, OPENXCVR_UNIFIED_CONNECTOR_LC},
    {"sff-8636/finisar-ftlc9551repm-100g-sr4", "FINISAR CORP", "00:90:65", "FTLC9551REPM", "A0", "XUB0AAQ", "qsfp28_sff8636", "mpo_1x12", 2, 5, 7, 2, 5, 2015, 9, 26, OPENXCVR_UNIFIED_CONNECTOR_MPO_1X12},
    {"cmis/fboss-cmis-5-3-osfp-800g-zr", "METAZR", "7C:B2:5C", "DP08SFP8-ZRB-29B", "01", "251356640", "osfp", "lc", 1, 8, 0x53, 5, 3, 2025, 3, 31, OPENXCVR_UNIFIED_CONNECTOR_LC}
};
/* Complete canonical shape, written from the SFP family golden and the JSON
 * contract. Hardware revision is independently supplied by the wire bytes above.
 * Date years are 2000 + YY, per schemas/unified/identity.yaml. */
static const char canonical_sfp[] =
    "{\"area\":\"identity\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"10.2\",\"family\":\"sff-8472\",\"reported_revision\":3},"
    "\"values\":{\"date_code\":{\"day\":7,\"month\":1,\"year\":2016},\"form_factor\":{\"name\":\"sfp_sff8472\",\"unified\":\"sfp_sff8472\"},"
    "\"hardware_revision\":\"A\",\"part_number\":\"FTLX8571D3BCL\",\"serial_number\":\"MUP0WB0\",\"vendor_name\":\"FINISAR CORP.\",\"vendor_oui\":\"00:90:65\"}}";
#define CMIS_DATE_CODE_PREFIX "{\"concept\":\"date_code\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"5.3\",\"family\":\"cmis\",\"reported_revision\":83},\"value\":"
static const char canonical_sfp_media[] =
    "{\"area\":\"media\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"10.2\",\"family\":\"sff-8472\",\"reported_revision\":3},"
    "\"values\":{\"connector\":{\"name\":\"lc\",\"unified\":\"lc\"}}}";
static void check_date_code(openxcvr_unified_xcvr *h, const char *expected) {
    char *json = NULL;
    size_t len = 0;
    assert(openxcvr_unified_get_value_json(h, OPENXCVR_UNIFIED_CONCEPT_DATE_CODE, &json, &len) == 0);
    assert(len == strlen(expected) && strcmp(json, expected) == 0);
    openxcvr_unified_string_free(json);
}
static void text_is(openxcvr_unified_text value, const char *expected) {
    assert(value.data != NULL);
    assert(value.len == strlen(expected));
    assert(memcmp(value.data, expected, value.len + 1) == 0);
}
/* Capability order follows the schema tree, not numeric code order. Check
 * the stable code and status even when a record grows before another concept. */
static void check_capability(const openxcvr_unified_capability_list *caps,
                             openxcvr_unified_concept concept, bool supported, int32_t reason) {
    const openxcvr_unified_capability *match = NULL;
    for (size_t i = 0; i < caps->count; ++i) {
        if (caps->items[i].concept == concept) {
            assert(match == NULL);
            match = &caps->items[i];
        }
    }
    assert(match && match->supported == supported && match->reason == reason);
}
static void check(openxcvr_unified_xcvr *h, const struct fixture *f, bool supplies_wavelength, bool transport) {
    const bool cmis = f->family == OPENXCVR_UNIFIED_FAMILY_CMIS;
    openxcvr_unified_standard s;
    openxcvr_unified_identity *id = NULL;
    openxcvr_unified_capability_list *caps = NULL;
    openxcvr_unified_capability cap;
    openxcvr_unified_error *error = NULL;
    char *json = NULL;
    size_t len = 0;
    assert(openxcvr_unified_get_standard(h, &s) == 0);
    assert(s.family == f->family && s.reported_revision == f->reported);
    assert(s.decoded_major == f->major && s.decoded_minor == f->minor && !s.assumed);
    assert(openxcvr_unified_read_identity(h, &id, &error) == 0 && !error);
    assert(id && id->size == sizeof(*id) && id->version == 1);
    assert(id->standard.family == s.family);
    text_is(id->vendor_name, f->vendor); text_is(id->vendor_oui, f->oui);
    text_is(id->part_number, f->pn); text_is(id->hardware_revision, f->rev);
    text_is(id->serial_number, f->sn);
    assert(id->has_form_factor && id->form_factor.value == f->form_code);
    text_is(id->form_factor.name, f->form);
    assert(id->has_date_code && id->date_code.has_year && id->date_code.has_month && id->date_code.has_day);
    assert(id->date_code.year == (uint64_t)f->year && id->date_code.month == (uint64_t)f->month && id->date_code.day == (uint64_t)f->day);
    assert(id->date_code.lot.data == NULL && id->clei.data == NULL);
    assert(openxcvr_unified_check_support(h, OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME, &cap, &error) == 0 && !error);
    assert(cap.concept == OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME && cap.supported && cap.reason == 0);
    assert(openxcvr_unified_list_capabilities(h, &caps, &error) == 0 && !error);
    const openxcvr_unified_concept new_reaches[] = {
        OPENXCVR_UNIFIED_CONCEPT_REACH_OM1, OPENXCVR_UNIFIED_CONCEPT_REACH_OM2,
        OPENXCVR_UNIFIED_CONCEPT_REACH_SMF, OPENXCVR_UNIFIED_CONCEPT_REACH_OM4,
        OPENXCVR_UNIFIED_CONCEPT_REACH_CABLE_SUPPORTED, OPENXCVR_UNIFIED_CONCEPT_REACH_CABLE_ACTUAL,
        OPENXCVR_UNIFIED_CONCEPT_REACH_OM5,
    };
    const openxcvr_unified_concept application_members[] = {
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_DECLARATION_KIND,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_HOST_INTERFACE_NAMESPACE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_HOST_INTERFACE_CODE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_HOST_INTERFACE_NAME,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_INTERFACE_NAMESPACE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_INTERFACE_CODE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_INTERFACE_NAME,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_HOST_LANE_COUNT,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_LANE_COUNT,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_TYPE_CODE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_APPLICATION_NUMBER,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_HOST_INTERFACE_GROUP,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_INTERFACE_GROUP,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_NAMESPACE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_BYTE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_BIT,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_CODE,
        OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_NAME,
    };
    const openxcvr_unified_concept readings[] = {
        OPENXCVR_UNIFIED_CONCEPT_TEMPERATURE_C, OPENXCVR_UNIFIED_CONCEPT_SUPPLY_VOLTAGE_V,
        OPENXCVR_UNIFIED_CONCEPT_TX_POWER_DBM, OPENXCVR_UNIFIED_CONCEPT_TX_BIAS_MA,
        OPENXCVR_UNIFIED_CONCEPT_RX_POWER_DBM,
        OPENXCVR_UNIFIED_CONCEPT_LASER_TEMPERATURE_C, OPENXCVR_UNIFIED_CONCEPT_TEC_CURRENT_MA,
    };
    const size_t previous_count = 19;
    const size_t status_count = OPENXCVR_UNIFIED_CONCEPT_LATCHED_TX_CDR_LOL
        - OPENXCVR_UNIFIED_CONCEPT_MODULE_STATE + 1;
    const size_t read_count = previous_count + sizeof(new_reaches) / sizeof(*new_reaches)
        + 2 + 1 + sizeof(application_members) / sizeof(*application_members)
        + sizeof(readings) / sizeof(*readings) + status_count
        + (OPENXCVR_UNIFIED_CONCEPT_TEC_CURRENT_MA_HEALTH_TRIPPED_BOUND
           - OPENXCVR_UNIFIED_CONCEPT_TEMPERATURE_C_HEALTH + 1);
    /* Selector-acquired and plan-only concepts still report capabilities.
     * Check the full schema census, including the gaps between code ranges. */
    const openxcvr_unified_concept ranges[][2] = {
        {1, OPENXCVR_UNIFIED_CONCEPT_LATCHED_TX_CDR_LOL},
        {OPENXCVR_UNIFIED_CONCEPT_HOST_SIDE_BER, OPENXCVR_UNIFIED_CONCEPT_GATED_MEDIA_SIDE_BIT_COUNT},
        {OPENXCVR_UNIFIED_CONCEPT_TX_DISABLE_CONTROL, OPENXCVR_UNIFIED_CONCEPT_APPLY_STAGED_APPLICATION},
        {OPENXCVR_UNIFIED_CONCEPT_RUNNING_FIRMWARE, OPENXCVR_UNIFIED_CONCEPT_FIRMWARE_MANAGEMENT_MAX_DURATION_COPY_MS},
        {OPENXCVR_UNIFIED_CONCEPT_VDM_OBSERVABLES, OPENXCVR_UNIFIED_CONCEPT_VDM_OBSERVABLES_LOW_WARNING},
        {OPENXCVR_UNIFIED_CONCEPT_POWER_CLASS, OPENXCVR_UNIFIED_CONCEPT_RX_CDR_BYPASS_SUPPORTED},
    };
    const size_t range_count = sizeof(ranges) / sizeof(*ranges);
    size_t expected_count = 0;
    assert(read_count == (size_t)ranges[0][1]);
    for (size_t i = 0; i < range_count; ++i) {
        expected_count += (size_t)(ranges[i][1] - ranges[i][0] + 1);
    }
    assert(caps && caps->size == sizeof(*caps) && caps->version == 1 && caps->count == expected_count);
    bool seen[OPENXCVR_UNIFIED_CONCEPT_RX_CDR_BYPASS_SUPPORTED + 1] = {false};
    for (size_t i = 0; i < caps->count; ++i) {
        const openxcvr_unified_concept c = caps->items[i].concept;
        size_t k = 0;
        while (k < range_count && (c < ranges[k][0] || c > ranges[k][1])) ++k;
        assert(k < range_count && !seen[c]);
        seen[c] = true;
    }
    for (size_t i = 0; i < sizeof(readings) / sizeof(*readings); ++i) {
        assert(readings[i] == (openxcvr_unified_concept)(48 + i));
    }
    /* CMIS 5.3 Page 01h byte 159 is 0Bh: both module monitors are advertised.
     * The flat fixture omits Page 01h; these older SFF revisions have no binding. */
    const bool monitor_page = cmis && supplies_wavelength;
    const int32_t monitor_reason = monitor_page ? 0
        : cmis ? OPENXCVR_UNIFIED_REASON_NOT_SUPPLIED : OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE;
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_TEMPERATURE_C, monitor_page, monitor_reason);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_SUPPLY_VOLTAGE_V, monitor_page, monitor_reason);
    const int32_t tx_reason = f->family == OPENXCVR_UNIFIED_FAMILY_SFF_8472
        ? OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE;
    /* The QSFP fixture reports Rev 2.5. TX power and average RX power are
     * bound in the family at Rev 2.11/2.12, but not at this revision. */
    const int32_t power_reason = f->family == OPENXCVR_UNIFIED_FAMILY_SFF_8636
        ? OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE : tx_reason;
    /* The ZR fixture has a qualified single near-end lane whenever Page 01h is
     * supplied. Capability does not need Page 11h, even over the recorder. */
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_TX_POWER_DBM, monitor_page,
                     cmis ? monitor_reason : power_reason);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_TX_BIAS_MA, monitor_page,
                     cmis ? monitor_reason : tx_reason);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_RX_POWER_DBM, monitor_page,
                     cmis ? monitor_reason : power_reason);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_LASER_TEMPERATURE_C, monitor_page,
                     cmis ? monitor_reason : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_TEC_CURRENT_MA, false,
                     OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE);
    assert(OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS == 29);
    /* Capabilities do not read a descriptor to decide completeness. The
     * historical SFF editions in this test have no qualified list table. */
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS, cmis,
                     cmis ? 0 : OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE);
    for (size_t i = 0; i < sizeof(application_members) / sizeof(*application_members); ++i) {
        const openxcvr_unified_concept c = application_members[i];
        const bool compliance = c >= OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_NAMESPACE &&
                                c <= OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_COMPLIANCE_NAME;
        const bool group = c == OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_HOST_INTERFACE_GROUP ||
                           c == OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_MEDIA_INTERFACE_GROUP;
        const bool declaration = c == OPENXCVR_UNIFIED_CONCEPT_APPLICATIONS_DECLARATION_KIND;
        const bool supported = cmis && !compliance && !group;
        check_capability(caps, c, supported, supported ? 0 :
                         (cmis && group) || (!cmis && (compliance || declaration))
                         ? OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE);
    }
    assert(OPENXCVR_UNIFIED_CONCEPT_HOST_LANE_COUNT == 27);
    assert(OPENXCVR_UNIFIED_CONCEPT_MEDIA_LANE_COUNT == 28);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME, true, 0);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_CONNECTOR, true, 0);
    /* These captures report SFP 10.2 and the QSFP 2.5–2.7 group. Optical reaches in those
     * families start later, so this revision has none. QSFP has no
     * cable_additional or cable_supported binding, and neither SFP nor QSFP
     * binds OM5. CMIS binds cable assembly length and the optical lengths;
     * this 5.3 ZR advertises SMF, so cable length and the multimode lengths
     * are not advertised and single-mode reach is. */
    const bool reach_family = f->family == OPENXCVR_UNIFIED_FAMILY_SFF_8472
        || f->family == OPENXCVR_UNIFIED_FAMILY_SFF_8636;
    const bool cable_family = f->family == OPENXCVR_UNIFIED_FAMILY_SFF_8472;
    const int32_t no_optical = reach_family
        ? OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE;
    const int32_t no_cable = cable_family
        ? OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE;
    /* The 5.3 ZR is paged SMF with an LC connector. Single-mode reach is
     * supported when Page 01h can be read, and not supplied when that page
     * is absent. Multimode lengths stay not advertised either way. */
    const bool optical_page = cmis && supplies_wavelength;
    /* On this CMIS 5.3 capture Page 01h also supplies the single-bank qualifier. */
    const bool lane_count = cmis && supplies_wavelength;
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_HOST_LANE_COUNT, false,
                     OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_MEDIA_LANE_COUNT, lane_count,
                     lane_count ? 0 : cmis ? OPENXCVR_UNIFIED_REASON_NOT_SUPPLIED : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_REACH, optical_page,
                     optical_page ? 0 : cmis ? OPENXCVR_UNIFIED_REASON_NOT_SUPPLIED : no_optical);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_REACH_OM3, false,
                     cmis ? OPENXCVR_UNIFIED_REASON_NOT_ADVERTISED : no_optical);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_REACH_CABLE_ADDITIONAL, false, no_cable);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_MAX_POWER_W, cmis,
                     cmis ? 0 : OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_WAVELENGTH_NM, supplies_wavelength,
                     supplies_wavelength ? 0 : cmis ? OPENXCVR_UNIFIED_REASON_NOT_SUPPLIED : OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE);
    check_capability(caps, OPENXCVR_UNIFIED_CONCEPT_MEDIA_TYPE, cmis,
                     cmis ? 0 : OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE);
    /* SFF-8636 binds four of these in verified editions only; SFF-8472 none. */
    const openxcvr_unified_concept details[] = {
        OPENXCVR_UNIFIED_CONCEPT_POWER_CLASS, OPENXCVR_UNIFIED_CONCEPT_MEDIA_TECHNOLOGY,
        OPENXCVR_UNIFIED_CONCEPT_WAVELENGTH_TOLERANCE_NM,
        OPENXCVR_UNIFIED_CONCEPT_TX_CDR_SUPPORTED, OPENXCVR_UNIFIED_CONCEPT_RX_CDR_SUPPORTED,
        OPENXCVR_UNIFIED_CONCEPT_TX_CDR_BYPASS_SUPPORTED, OPENXCVR_UNIFIED_CONCEPT_RX_CDR_BYPASS_SUPPORTED,
    };
    for (size_t i = 0; i < sizeof(details) / sizeof(*details); ++i) {
        assert(details[i] == (openxcvr_unified_concept)(OPENXCVR_UNIFIED_CONCEPT_POWER_CLASS + i));
        /* Power class and technology are on Page 00h, the rest on Page 01h. */
        const bool supported = cmis && (i < 2 || supplies_wavelength);
        const bool qsfp_bound = f->family == OPENXCVR_UNIFIED_FAMILY_SFF_8636 && i >= 1 && i <= 4;
        check_capability(caps, details[i], supported,
                         supported ? 0 : cmis ? OPENXCVR_UNIFIED_REASON_NOT_SUPPLIED
                         : qsfp_bound ? OPENXCVR_UNIFIED_REASON_REVISION_HAS_NONE : OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE);
    }
    for (size_t i = 0; i < sizeof(new_reaches) / sizeof(*new_reaches); ++i) {
        assert(new_reaches[i] == (openxcvr_unified_concept)(previous_count + 1 + i));
        const bool qsfp_bound = new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM1
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM2
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_SMF
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM4
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_CABLE_ACTUAL;
        bool supported = false;
        int32_t reason = qsfp_bound ? no_optical : no_cable;
        if (cmis && new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_SMF) {
            supported = optical_page;
            reason = optical_page ? 0 : OPENXCVR_UNIFIED_REASON_NOT_SUPPLIED;
        } else if (cmis && (new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM2
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM4
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM5
            || new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_CABLE_ACTUAL)) {
            reason = OPENXCVR_UNIFIED_REASON_NOT_ADVERTISED;
        } else if (new_reaches[i] == OPENXCVR_UNIFIED_CONCEPT_REACH_OM5) {
            reason = OPENXCVR_UNIFIED_REASON_FAMILY_HAS_NONE;
        }
        check_capability(caps, new_reaches[i], supported, reason);
    }
    assert(openxcvr_unified_read_identity_json(h, &json, &len) == 0);
    assert(len == strlen(json));
    if (f->family == 3) { assert(strcmp(json, canonical_sfp) == 0); }
    openxcvr_unified_string_free(json);
    assert(openxcvr_unified_list_capabilities_json(h, &json, &len) == 0 && len == strlen(json));
    openxcvr_unified_string_free(json);
    assert(openxcvr_unified_check_support_json(h, OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME, &json, &len) == 0 && len == strlen(json));
    openxcvr_unified_string_free(json);
    assert(openxcvr_unified_get_value_json(h, OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME, &json, &len) == 0 && len == strlen(json));
    openxcvr_unified_string_free(json);
    if (f->family == 1) {
        check_date_code(h, CMIS_DATE_CODE_PREFIX "{\"day\":31,\"month\":3,\"year\":2025}}");
    }
    openxcvr_unified_capability_list_free(caps);
    openxcvr_unified_identity_free(id);
    openxcvr_unified_media *media = NULL;
    if (cmis && transport) {
        /* The ZR advertises five NAD banks. This recording does not serve
         * Page 1Ch, so its callback error is not success or known missing. */
        assert(openxcvr_unified_read_media(h, &media, &error) == OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT);
        assert(!media && error && error->kind == OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT);
        assert(strstr(error->message.data, "page=0x1c offset=128"));
        openxcvr_unified_error_free(error);
        assert(openxcvr_unified_read_media_json(h, &json, &len) == OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT);
        assert(len == strlen(json) && strstr(json, "\"kind\":\"transport\""));
        openxcvr_unified_string_free(json);
        return;
    }
    assert(openxcvr_unified_read_media(h, &media, &error) == 0 && !error);
    assert(media && media->size == sizeof(*media) && media->version == OPENXCVR_UNIFIED_MEDIA_VERSION);
    assert(media->standard.family == f->family && media->standard.reported_revision == f->reported);
    assert(!media->has_applications);
    assert(media->has_connector && media->connector.value == f->connector_code);
    text_is(media->connector.name, f->connector);
    assert(media->has_media_type == cmis && media->has_wavelength_nm == supplies_wavelength);
    assert(!media->has_host_lane_count && media->has_media_lane_count == lane_count);
    if (lane_count) { assert(media->media_lane_count == 1); } /* CMIS 5.3 00h:210 = FEh. */
    if (cmis) { assert(media->media_type.value == OPENXCVR_UNIFIED_MEDIA_TYPE_OPTICAL_SMF); }
    if (supplies_wavelength) {
        /* CMIS 5.3 Page 01h bytes 138–139: 0x78ea in 0.05 nm units. */
        assert(media->wavelength_nm > 1547.699999 && media->wavelength_nm < 1547.700001);
        /* Bytes 140–141: 0x821e in 0.005 nm units. */
        assert(media->wavelength_tolerance_nm > 166.549999 && media->wavelength_tolerance_nm < 166.550001);
        /* Bytes 161 and 162 bits 1:0 = 01b: a CDR that cannot be bypassed. */
        assert(media->tx_cdr_supported && media->has_tx_cdr_bypass_supported && !media->tx_cdr_bypass_supported);
        assert(media->rx_cdr_supported && media->has_rx_cdr_bypass_supported && !media->rx_cdr_bypass_supported);
    }
    assert(media->has_wavelength_tolerance_nm == supplies_wavelength);
    assert(media->has_tx_cdr_supported == supplies_wavelength && media->has_rx_cdr_supported == supplies_wavelength);
    assert(media->has_power_class == cmis && media->has_media_technology == cmis);
    if (cmis) { /* 00h:200 bits 7:5 = 111b; 00h:212 = 10h. */
        assert(media->power_class == 8);
        assert(media->media_technology.value == OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_TUNABLE_C_BAND);
    }
    assert(openxcvr_unified_read_media_json(h, &json, &len) == 0);
    assert(len == strlen(json));
    if (f->family == 3) { assert(strcmp(json, canonical_sfp_media) == 0); }
    openxcvr_unified_string_free(json);
    openxcvr_unified_media_free(media);
}
static size_t load(const char *path, uint8_t *out, size_t limit) {
    FILE *file = fopen(path, "rb"); size_t len;
    assert(file); len = fread(out, 1, limit, file); assert(!ferror(file));
    assert(feof(file)); assert(fclose(file) == 0); return len;
}
struct transport_ctx { uint8_t *data; size_t len; const uint8_t *page01, *page13, *page2f; };
static int32_t read_bytes(void *ctx, uint8_t addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *buf, size_t len) {
    struct transport_ctx *t = (struct transport_ctx *)ctx;
    /* Identifier probes use 0x50; SFF-8472 A0h requests use 0xa0. */
    if ((addr != 0x50 && !(addr == 0xa0 && page == 0)) || bank) { return -5; }
    /* The CMIS 5.3 recorder supplies only the Page 01h reads exercised here,
     * including laser observable (145), RX measurement type (151),
     * status controls/flag advertisements (155, 157/158), scalar/optical advertisements (159/160),
     * the CDR advertisements (161/162) and the wavelength with its tolerance (138-141). */
    if (addr == 0x50 && page == 1 && t->page01 &&
        ((len == 1 && (offset == 132 || offset == 137 || offset == 142 || offset == 145 || offset == 151 || offset == 155 || offset == 175))
         || (offset == 138 && len == 4) || (offset >= 157 && offset <= 162 && len <= 163u - offset))) {
        memcpy(buf, t->page01 + (offset - 128), len); return 0;
    }
    /* Capability acquisition reads advertisements, never measurements. */
    if (page == 0x13 && t->page13 && len == 1 && (offset == 129 || offset == 130)) {
        buf[0] = t->page13[offset - 128]; return 0;
    }
    if (page == 0x2f && t->page2f && len == 1 && offset == 128) {
        buf[0] = t->page2f[0]; return 0;
    }
    if (page || (size_t)offset > t->len || len > t->len - offset) { return -5; }
    memcpy(buf, t->data + offset, len); return 0;
}
static int32_t fail_read(void *ctx, uint8_t addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *buf, size_t len) {
    (void)ctx; (void)addr; (void)page; (void)bank; (void)offset; (void)buf; (void)len; return -72;
}
/* Every begin/finish route, including installed static/shared consumers. */
static void drive_step(openxcvr_unified_step *step, struct transport_ctx *ctx) {
    openxcvr_unified_read_request r, again;
    openxcvr_unified_error *error = NULL;
    bool done = false;
    uint8_t buf[256];
    memset(&r, 0, sizeof(r)); r.size = sizeof(r);
    for (;;) {
        assert(openxcvr_unified_step_next(step, &r, &done, &error) == 0 && !error);
        if (done) { break; }
        again = r;
        assert(openxcvr_unified_step_next(step, &again, &done, &error) == 0 && !done && !error);
        assert(memcmp(&r, &again, sizeof(r)) == 0);
        assert(r.len <= sizeof(buf));
        assert(read_bytes(ctx, r.slave_addr, r.page, r.bank, r.offset, buf, r.len) == 0);
        assert(openxcvr_unified_step_supply(step, buf, r.len, &error) == 0 && !error);
    }
}
static void check_steps(struct transport_ctx *ctx, const struct fixture *f) {
    openxcvr_unified_step *step = NULL;
    openxcvr_unified_xcvr *h = NULL, *direct = NULL;
    openxcvr_unified_error *error = NULL;
    char *json = NULL, *expected = NULL;
    size_t len = 0, expected_len = 0;
    int operation;
    assert(openxcvr_unified_begin_open(NULL, &step, &error) == 0 && !error);
    drive_step(step, ctx);
    assert(openxcvr_unified_finish_open(step, &h, &json, &len, &error) == 0 && h && !json && len == 0 && !error);
    openxcvr_unified_step_free(step);
    /* Compare the two caller-supplied transports, not an incomplete flat capture. */
    openxcvr_unified_transport transport = { .size = sizeof(transport), .ctx = ctx, .read = read_bytes };
    assert(openxcvr_unified_open_transport(&transport, NULL, &direct, &error) == 0 && !error);
    for (operation = 0; operation < (f->family == OPENXCVR_UNIFIED_FAMILY_CMIS ? 4 : 5); ++operation) {
        switch (operation) {
        case 0:
            assert(openxcvr_unified_begin_read_area(h, OPENXCVR_UNIFIED_AREA_IDENTITY, &step, &error) == 0 && !error);
            assert(openxcvr_unified_read_identity_json(direct, &expected, &expected_len) == 0); break;
        case 1: {
            int32_t concept = f->family == 1 ? OPENXCVR_UNIFIED_CONCEPT_DATE_CODE : OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME;
            assert(openxcvr_unified_begin_get_value(h, concept, &step, &error) == 0 && !error);
            assert(openxcvr_unified_get_value_json(direct, concept, &expected, &expected_len) == 0); break;
        }
        case 2:
            assert(openxcvr_unified_begin_check_support(h, OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME, &step, &error) == 0 && !error);
            assert(openxcvr_unified_check_support_json(direct, OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME, &expected, &expected_len) == 0); break;
        case 3:
            assert(openxcvr_unified_begin_list_capabilities(h, &step, &error) == 0 && !error);
            assert(openxcvr_unified_list_capabilities_json(direct, &expected, &expected_len) == 0); break;
        default:
            assert(openxcvr_unified_begin_summary(h, &step, &error) == 0 && !error);
            assert(openxcvr_unified_read_summary_json(direct, &expected, &expected_len) == 0); break;
        }
        drive_step(step, ctx);
        assert(openxcvr_unified_finish_json(step, &json, &len, &error) == 0 && !error);
        assert(len == expected_len && memcmp(json, expected, len + 1) == 0);
        if (operation == 0 && f->family == 3) { assert(strcmp(json, canonical_sfp) == 0); }
        openxcvr_unified_string_free(json); openxcvr_unified_string_free(expected);
        openxcvr_unified_step_free(step);
    }
    openxcvr_unified_close(h); openxcvr_unified_close(direct);
    /* Supplied failures are terminal outcomes, never next/supply statuses. */
    assert(openxcvr_unified_begin_open(NULL, &step, &error) == 0 && !error);
    {
        openxcvr_unified_read_request r; bool done = false;
        r.size = sizeof(r);
        assert(openxcvr_unified_step_next(step, &r, &done, &error) == 0 && !done);
        assert(openxcvr_unified_step_supply_failure(step, "C sentinel", &error) == 0 && !error);
        r.len = 12345;
        assert(openxcvr_unified_step_next(step, &r, &done, &error) == 0 && done && r.len == 12345);
        assert(openxcvr_unified_finish_open(step, &h, &json, &len, &error) == OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT);
        assert(!h && !error && json && len == strlen(json) && strstr(json, "C sentinel"));
        openxcvr_unified_string_free(json);
    }
    openxcvr_unified_step_free(step); openxcvr_unified_step_free(NULL);
}
int main(int argc, char **argv) {
    char path[4096]; uint8_t bytes[1024], page01[129], page13[129], page2f[129]; size_t i, len;
    openxcvr_unified_xcvr *h = NULL; openxcvr_unified_error *error = NULL;
    char *json = NULL; size_t json_len = 0;
    openxcvr_unified_transport t;
    struct transport_ctx ctx;
    assert(argc == 2);
    for (i = 0; i < sizeof(fixtures) / sizeof(fixtures[0]); ++i) {
        const struct fixture *f = &fixtures[i];
        assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s", argv[1], f->stem) > 0);
        assert(openxcvr_unified_open_path(path, NULL, &h, &error) == 0 && !error);
        const bool cmis = f->family == OPENXCVR_UNIFIED_FAMILY_CMIS;
        check(h, f, cmis, false); openxcvr_unified_close(h);
        if (f->family == 3) {
            snprintf(path, sizeof(path), "%s/tests/fixtures/%s.a0h.bin", argv[1], f->stem);
            len = load(path, bytes, sizeof(bytes));
        } else {
            snprintf(path, sizeof(path), "%s/tests/fixtures/%s.lower.bin", argv[1], f->stem);
            len = load(path, bytes, sizeof(bytes));
            snprintf(path, sizeof(path), "%s/tests/fixtures/%s.page-00h.bin", argv[1], f->stem);
            len += load(path, bytes + len, sizeof(bytes) - len);
        }
        assert(openxcvr_unified_open_bytes(bytes, len, NULL, &h, &error) == 0 && !error);
        check(h, f, false, false); openxcvr_unified_close(h);
        ctx = (struct transport_ctx){.data = bytes, .len = len};
        if (cmis) {
            snprintf(path, sizeof(path), "%s/tests/fixtures/%s.page-01h.bin", argv[1], f->stem);
            assert(load(path, page01, sizeof(page01)) == 128);
            snprintf(path, sizeof(path), "%s/tests/fixtures/%s.page-13h.bin", argv[1], f->stem);
            assert(load(path, page13, sizeof(page13)) == 128);
            snprintf(path, sizeof(path), "%s/tests/fixtures/%s.page-2fh.bin", argv[1], f->stem);
            assert(load(path, page2f, sizeof(page2f)) == 128);
            ctx.page01 = page01; ctx.page13 = page13; ctx.page2f = page2f;
        }
        check_steps(&ctx, f);
        t.size = sizeof(t); t.ctx = &ctx; t.read = read_bytes; t.write = NULL;
        assert(openxcvr_unified_open_transport(&t, NULL, &h, &error) == 0 && !error);
        check(h, f, cmis, true); openxcvr_unified_close(h);
        if (f->family == 1) {
            /* End the CMIS 5.3 capture halfway through the two-byte day. */
            assert(openxcvr_unified_open_bytes(bytes, 187, NULL, &h, &error) == 0 && !error);
            check_date_code(h, CMIS_DATE_CODE_PREFIX "{\"month\":3,\"year\":2025}}");
            openxcvr_unified_close(h);
        }
    }
    t.read = fail_read;
    assert(openxcvr_unified_open_transport(&t, NULL, &h, &error) == OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT);
    assert(h == NULL && error && error->kind == OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT);
    assert(strstr(error->message.data, "-72")); openxcvr_unified_error_free(error);
    snprintf(path, sizeof(path), "%s/tests/fixtures/does-not-exist-t13", argv[1]);
    assert(openxcvr_unified_open_path(path, NULL, &h, &error) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
    assert(h == NULL && error && error->message.data && error->message.len > 0);
    assert(error->size == sizeof(*error) && error->version == 1);
    assert(openxcvr_unified_error_to_json(error, &json, &json_len) == 0);
    assert(json_len == strlen(json));
    /* Installed consumer parses this complete error with Python's JSON parser. */
    puts(json);
    openxcvr_unified_string_free(json); openxcvr_unified_error_free(error);
    assert(openxcvr_unified_open_bytes(bytes, len, NULL, &h, &error) == 0 && !error);
    {
        openxcvr_unified_media *media = NULL;
        assert(openxcvr_unified_read_media(h, NULL, &error) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        assert(media == NULL && error && error->kind == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        assert(error->message.data && error->message.len > 0);
        openxcvr_unified_error_free(error);
        assert(openxcvr_unified_read_media(NULL, &media, &error) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        assert(media == NULL && error && error->kind == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        openxcvr_unified_error_free(error);
        assert(openxcvr_unified_read_media_json(h, NULL, &json_len) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        openxcvr_unified_close(h);
    }
    openxcvr_unified_close(NULL); openxcvr_unified_error_free(NULL);
    openxcvr_unified_identity_free(NULL); openxcvr_unified_media_free(NULL);
    openxcvr_unified_capability_list_free(NULL); openxcvr_unified_string_free(NULL);
    puts("Unified identity: three family goldens, path/bytes/callback, media connector, canonical JSON and errors passed");
    return 0;
}
