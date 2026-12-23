/* Unified golden parity (spec §9): open every capture under tests/fixtures
 * through the C ABI and compare canonical JSON serialized from the returned
 * TYPED identity, media and health (or the typed open error) with the goldens written
 * by the Rust core (tools/regen-unified-goldens.sh; see tests/golden/unified/README.md).
 * The serializer below walks only the returned fields: no core JSON is passed
 * through, so a struct member dropped or renamed by the ABI fails here.
 *
 * Corpus rule, shared with the Rust generator: every capture opens strictly,
 * except an SFF capture whose compliance byte is 0x00 (unspecified), which
 * opens only with assume_nearest_revision; a refused strict open contributes
 * its typed unknown_revision error instead of an area result.
 *
 * Counts above 2^53 are not read from these fixtures. Rust json::concept
 * encodes a synthetic Value::Count(1<<60) as wire 1152921504606847000
 * (typed value 1152921504606846976). The FFI test projects that count
 * through leaf() and identity.set onto date_code.year.
 * check_public_count_member_width() only proves the public uint64_t member
 * is 8 bytes wide and stores that value exactly. uint64_t does not hold
 * every binary64 integer: 2^64 is a binary64 integer and does not fit.
 * PHP's native signed integer stops earlier, at PHP_INT_MAX. Neither check
 * is a physical end-to-end read. The fixture loop below still uses the
 * public ABI on the captured modules (see the README's count section).
 */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#include <dirent.h>
#else
#include <io.h>
#include <stdint.h>
#endif
#include <openxcvr/unified.h>
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

/* ── canonical JSON over the returned typed fields ───────────────────────── */

struct sbuf {
    char *data;
    size_t len, cap;
};

static void sbuf_add(struct sbuf *b, const char *s, size_t n) {
    if (b->len + n + 1 > b->cap) {
        size_t cap = b->cap ? b->cap : 256;
        char *grown;
        while (cap < b->len + n + 1) { cap *= 2; }
        grown = realloc(b->data, cap);
        assert(grown);
        b->data = grown;
        b->cap = cap;
    }
    memcpy(b->data + b->len, s, n);
    b->len += n;
    b->data[b->len] = '\0';
}

static void sbuf_str(struct sbuf *b, const char *s) { sbuf_add(b, s, strlen(s)); }

static void sbuf_member(struct sbuf *b, int *first, const char *key) {
    if (!*first) { sbuf_str(b, ","); }
    *first = 0;
    sbuf_str(b, "\"");
    sbuf_str(b, key);
    sbuf_str(b, "\":");
}

/* RFC 8785 string escaping: the five control short escapes, lowercase \u00xx
 * for other control characters, quote and backslash, every other byte as-is. */
static void sbuf_text(struct sbuf *b, const openxcvr_unified_text *t) {
    size_t i;
    assert(t->data != NULL);
    sbuf_str(b, "\"");
    for (i = 0; i < t->len; ++i) {
        unsigned char c = (unsigned char)t->data[i];
        switch (c) {
        case '"': sbuf_str(b, "\\\""); break;
        case '\\': sbuf_str(b, "\\\\"); break;
        case '\b': sbuf_str(b, "\\b"); break;
        case '\f': sbuf_str(b, "\\f"); break;
        case '\n': sbuf_str(b, "\\n"); break;
        case '\r': sbuf_str(b, "\\r"); break;
        case '\t': sbuf_str(b, "\\t"); break;
        default:
            if (c < 0x20) {
                char esc[8];
                snprintf(esc, sizeof(esc), "\\u%04x", (unsigned)c);
                sbuf_str(b, esc);
            } else {
                sbuf_add(b, &t->data[i], 1);
            }
        }
    }
    sbuf_str(b, "\"");
}

static void sbuf_uint(struct sbuf *b, uint64_t value) {
    char digits[32];
    snprintf(digits, sizeof(digits), "%llu", (unsigned long long)value);
    sbuf_str(b, digits);
}

/* Re-encode the fixture's actual binary64 value at the shortest precision
 * that round trips through strtod. The fixture VDM thresholds also exercise
 * JCS's exponential range. This is a fixture serializer, not a JCS library. */
static void sbuf_quantity(struct sbuf *b, double value) {
    char text[64];
    int places;
    double magnitude = value < 0 ? -value : value;
    if (value == 0) { sbuf_str(b, "0"); return; }
    if (magnitude < 1e-6 || magnitude >= 1e21) {
        for (places = 0; places <= 16; ++places) {
            char *end;
            int len = snprintf(text, sizeof(text), "%.*e", places, value);
            assert(len > 0 && (size_t)len < sizeof(text));
            if (strtod(text, &end) == value && *end == '\0') {
                char *exponent = strchr(text, 'e');
                int power = (int)strtol(exponent + 1, NULL, 10);
                assert(snprintf(exponent, sizeof(text) - (size_t)(exponent - text), "e%+d", power) > 0);
                sbuf_str(b, text);
                return;
            }
        }
        assert(!"no exact exponential round trip for fixture quantity");
    }
    /* Binary64 needs at most 17 significant digits; this fixed-point
     * range can put up to five leading zeros after the decimal point. */
    for (places = 0; places <= 22; ++places) {
        char *end;
        int len = snprintf(text, sizeof(text), "%.*f", places, value);
        assert(len > 0 && (size_t)len < sizeof(text));
        if (strtod(text, &end) == value && *end == '\0') {
            sbuf_add(b, text, (size_t)len);
            return;
        }
    }
    assert(!"no exact binary64 round trip for fixture quantity");
}

static const char *family_name(int32_t family) {
    switch (family) {
    case OPENXCVR_UNIFIED_FAMILY_CMIS: return "cmis";
    case OPENXCVR_UNIFIED_FAMILY_SFF_8636: return "sff-8636";
    case OPENXCVR_UNIFIED_FAMILY_SFF_8472: return "sff-8472";
    default: assert(!"unknown family"); return NULL;
    }
}

static const char *kind_name(int32_t kind) {
    switch (kind) {
    case OPENXCVR_UNIFIED_ERROR_KIND_UNSUPPORTED: return "unsupported";
    case OPENXCVR_UNIFIED_ERROR_KIND_UNKNOWN_REVISION: return "unknown_revision";
    case OPENXCVR_UNIFIED_ERROR_KIND_UNKNOWN_IDENTIFIER: return "unknown_identifier";
    case OPENXCVR_UNIFIED_ERROR_KIND_NOT_SUPPLIED: return "not_supplied";
    case OPENXCVR_UNIFIED_ERROR_KIND_INVALID_DATA: return "invalid_data";
    case OPENXCVR_UNIFIED_ERROR_KIND_TRANSPORT: return "transport";
    case OPENXCVR_UNIFIED_ERROR_KIND_STATE_CHANGING_READ: return "state_changing_read";
    case OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST: return "invalid_request";
    case OPENXCVR_UNIFIED_ERROR_KIND_NOT_READY: return "not_ready";
    default: assert(!"unknown error kind"); return NULL;
    }
}

static const char *form_factor_name(int32_t value) {
    switch (value) {
    case OPENXCVR_UNIFIED_FORM_FACTOR_SOLDERED_MODULE_SFF8472: return "soldered_module_sff8472";
    case OPENXCVR_UNIFIED_FORM_FACTOR_SFP_SFF8472: return "sfp_sff8472";
    case OPENXCVR_UNIFIED_FORM_FACTOR_QSFP_INF8438: return "qsfp_inf8438";
    case OPENXCVR_UNIFIED_FORM_FACTOR_QSFP_PLUS_SFF8636: return "qsfp_plus_sff8636";
    case OPENXCVR_UNIFIED_FORM_FACTOR_QSFP28_SFF8636: return "qsfp28_sff8636";
    case OPENXCVR_UNIFIED_FORM_FACTOR_MICRO_QSFP: return "micro_qsfp";
    case OPENXCVR_UNIFIED_FORM_FACTOR_QSFP_DD: return "qsfp_dd";
    case OPENXCVR_UNIFIED_FORM_FACTOR_OSFP: return "osfp";
    case OPENXCVR_UNIFIED_FORM_FACTOR_DSFP: return "dsfp";
    case OPENXCVR_UNIFIED_FORM_FACTOR_QSFP_PLUS_CMIS: return "qsfp_plus_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_SFP_DD_CMIS: return "sfp_dd_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_SFP_PLUS_CMIS: return "sfp_plus_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_OSFP_XD_CMIS: return "osfp_xd_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_OIF_ELSFP_CMIS: return "oif_elsfp_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_CDFP_X4_PCIE_CMIS: return "cdfp_x4_pcie_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_CDFP_X8_PCIE_CMIS: return "cdfp_x8_pcie_cmis";
    case OPENXCVR_UNIFIED_FORM_FACTOR_CDFP_X16_PCIE_CMIS: return "cdfp_x16_pcie_cmis";
    default: assert(!"unknown form factor value"); return NULL;
    }
}

static const char *connector_name(openxcvr_unified_connector value) {
    switch (value) {
    case OPENXCVR_UNIFIED_CONNECTOR_NONE: return NULL;
    case OPENXCVR_UNIFIED_CONNECTOR_SC: return "sc";
    case OPENXCVR_UNIFIED_CONNECTOR_FIBRE_CHANNEL_STYLE_1_COPPER: return "fibre_channel_style_1_copper";
    case OPENXCVR_UNIFIED_CONNECTOR_FIBRE_CHANNEL_STYLE_2_COPPER: return "fibre_channel_style_2_copper";
    case OPENXCVR_UNIFIED_CONNECTOR_BNC_TNC: return "bnc_tnc";
    case OPENXCVR_UNIFIED_CONNECTOR_FIBRE_CHANNEL_COAX_HEADERS: return "fibre_channel_coax_headers";
    case OPENXCVR_UNIFIED_CONNECTOR_FIBER_JACK: return "fiber_jack";
    case OPENXCVR_UNIFIED_CONNECTOR_LC: return "lc";
    case OPENXCVR_UNIFIED_CONNECTOR_MT_RJ: return "mt_rj";
    case OPENXCVR_UNIFIED_CONNECTOR_MU: return "mu";
    case OPENXCVR_UNIFIED_CONNECTOR_SG: return "sg";
    case OPENXCVR_UNIFIED_CONNECTOR_OPTICAL_PIGTAIL: return "optical_pigtail";
    case OPENXCVR_UNIFIED_CONNECTOR_MPO_1X12: return "mpo_1x12";
    case OPENXCVR_UNIFIED_CONNECTOR_MPO_2X16: return "mpo_2x16";
    case OPENXCVR_UNIFIED_CONNECTOR_HSSDC_II: return "hssdc_ii";
    case OPENXCVR_UNIFIED_CONNECTOR_COPPER_PIGTAIL: return "copper_pigtail";
    case OPENXCVR_UNIFIED_CONNECTOR_RJ45: return "rj45";
    case OPENXCVR_UNIFIED_CONNECTOR_NO_SEPARABLE_CONNECTOR: return "no_separable_connector";
    case OPENXCVR_UNIFIED_CONNECTOR_MXC_2X16: return "mxc_2x16";
    case OPENXCVR_UNIFIED_CONNECTOR_CS_OPTICAL: return "cs_optical";
    case OPENXCVR_UNIFIED_CONNECTOR_SN_OPTICAL: return "sn_optical";
    case OPENXCVR_UNIFIED_CONNECTOR_MPO_2X12: return "mpo_2x12";
    case OPENXCVR_UNIFIED_CONNECTOR_MPO_1X16: return "mpo_1x16";
    default: assert(!"invalid connector value"); return NULL;
    }
}

static const char *media_type_name(openxcvr_unified_media_type value) {
    switch (value) {
    case OPENXCVR_UNIFIED_MEDIA_TYPE_NONE: return NULL;
    case OPENXCVR_UNIFIED_MEDIA_TYPE_OPTICAL_MMF: return "optical_mmf";
    case OPENXCVR_UNIFIED_MEDIA_TYPE_OPTICAL_SMF: return "optical_smf";
    case OPENXCVR_UNIFIED_MEDIA_TYPE_OPTICAL: return "optical";
    case OPENXCVR_UNIFIED_MEDIA_TYPE_COPPER: return "copper";
    case OPENXCVR_UNIFIED_MEDIA_TYPE_ACTIVE_CABLE: return "active_cable";
    case OPENXCVR_UNIFIED_MEDIA_TYPE_BASE_T: return "base_t";
    default: assert(!"invalid media_type value"); return NULL;
    }
}

static const char *media_technology_name(openxcvr_unified_media_technology value) {
    switch (value) {
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_NONE: return NULL;
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_VCSEL_850NM: return "vcsel_850nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_VCSEL_1310NM: return "vcsel_1310nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_VCSEL_1550NM: return "vcsel_1550nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_FP_1310NM: return "fp_1310nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_DFB_1310NM: return "dfb_1310nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_DFB_1550NM: return "dfb_1550nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_EML_1310NM: return "eml_1310nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_EML_1550NM: return "eml_1550nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_DFB_1490NM: return "dfb_1490nm";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_TUNABLE_C_BAND: return "tunable_c_band";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_TUNABLE_L_BAND: return "tunable_l_band";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_UNEQUALIZED: return "copper_unequalized";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_PASSIVE_EQUALIZED: return "copper_passive_equalized";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LIMITING_ACTIVE_NEAR_FAR: return "copper_limiting_active_near_far";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LIMITING_ACTIVE_FAR: return "copper_limiting_active_far";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LIMITING_ACTIVE_NEAR: return "copper_limiting_active_near";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LINEAR_ACTIVE: return "copper_linear_active";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LINEAR_ACTIVE_NEAR_FAR: return "copper_linear_active_near_far";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LINEAR_ACTIVE_FAR: return "copper_linear_active_far";
    case OPENXCVR_UNIFIED_MEDIA_TECHNOLOGY_COPPER_LINEAR_ACTIVE_NEAR: return "copper_linear_active_near";
    default: assert(!"invalid media_technology value"); return NULL;
    }
}

/* Members appear in canonical (UTF-16 sorted) key order at every level;
 * absent members are omitted, never null. */
static void serialize_standard(struct sbuf *out, const openxcvr_unified_standard *s) {
    char revision[16];
    sbuf_str(out, "{\"assumed\":");
    sbuf_str(out, s->assumed ? "true" : "false");
    snprintf(revision, sizeof(revision), "%u.%u", (unsigned)s->decoded_major, (unsigned)s->decoded_minor);
    sbuf_str(out, ",\"decoded_revision\":\"");
    sbuf_str(out, revision);
    sbuf_str(out, "\",\"family\":\"");
    sbuf_str(out, family_name(s->family));
    sbuf_str(out, "\",\"reported_revision\":");
    sbuf_uint(out, s->reported_revision);
    sbuf_str(out, "}");
}

static void serialize_identity(struct sbuf *out, const openxcvr_unified_identity *id) {
    const openxcvr_unified_date_code_record *date;
    int first = 1;
    assert(id->size == sizeof(*id) && id->version == OPENXCVR_UNIFIED_IDENTITY_VERSION);
    sbuf_str(out, "{\"area\":\"identity\",\"standard\":");
    serialize_standard(out, &id->standard);
    sbuf_str(out, ",\"values\":{");
    if (id->clei.data != NULL) {
        sbuf_member(out, &first, "clei");
        sbuf_text(out, &id->clei);
    }
    if (id->has_date_code) {
        int inner = 1;
        sbuf_member(out, &first, "date_code");
        sbuf_str(out, "{");
        date = &id->date_code;
        if (date->has_day) { sbuf_member(out, &inner, "day"); sbuf_uint(out, date->day); }
        if (date->lot.data != NULL) { sbuf_member(out, &inner, "lot"); sbuf_text(out, &date->lot); }
        if (date->has_month) { sbuf_member(out, &inner, "month"); sbuf_uint(out, date->month); }
        if (date->has_year) { sbuf_member(out, &inner, "year"); sbuf_uint(out, date->year); }
        sbuf_str(out, "}");
    }
    if (id->has_form_factor) {
        sbuf_member(out, &first, "form_factor");
        sbuf_str(out, "{\"name\":");
        sbuf_text(out, &id->form_factor.name);
        if (id->form_factor.value != OPENXCVR_UNIFIED_FORM_FACTOR_NONE) {
            sbuf_str(out, ",\"unified\":\"");
            sbuf_str(out, form_factor_name(id->form_factor.value));
            sbuf_str(out, "\"");
        }
        sbuf_str(out, "}");
    }
    if (id->hardware_revision.data != NULL) { sbuf_member(out, &first, "hardware_revision"); sbuf_text(out, &id->hardware_revision); }
    if (id->part_number.data != NULL) { sbuf_member(out, &first, "part_number"); sbuf_text(out, &id->part_number); }
    if (id->serial_number.data != NULL) { sbuf_member(out, &first, "serial_number"); sbuf_text(out, &id->serial_number); }
    if (id->vendor_name.data != NULL) { sbuf_member(out, &first, "vendor_name"); sbuf_text(out, &id->vendor_name); }
    if (id->vendor_oui.data != NULL) { sbuf_member(out, &first, "vendor_oui"); sbuf_text(out, &id->vendor_oui); }
    sbuf_str(out, "}}");
}

/* A supplied enum always carries its source name. NONE means no unified
 * classification (JSON null), not that the field or the source name is absent. */
static void serialize_enum(struct sbuf *out, const openxcvr_unified_text *name, const char *unified) {
    sbuf_str(out, "{\"name\":");
    sbuf_text(out, name);
    sbuf_str(out, ",\"unified\":");
    if (unified) {
        sbuf_str(out, "\"");
        sbuf_str(out, unified);
        sbuf_str(out, "\"");
    } else {
        sbuf_str(out, "null");
    }
    sbuf_str(out, "}");
}

static void serialize_reach(struct sbuf *out, const openxcvr_unified_reach_record *reach) {
    int first = 1;
    sbuf_str(out, "{");
#define REACH_MEMBER(member) do { \
    if (reach->has_##member) { \
        sbuf_member(out, &first, #member); \
        sbuf_quantity(out, reach->member); \
    } \
} while (0)
    REACH_MEMBER(cable_actual);
    REACH_MEMBER(cable_additional);
    REACH_MEMBER(cable_supported);
    REACH_MEMBER(om1);
    REACH_MEMBER(om2);
    REACH_MEMBER(om3);
    REACH_MEMBER(om4);
    REACH_MEMBER(om5);
    REACH_MEMBER(smf);
#undef REACH_MEMBER
    sbuf_str(out, "}");
}

static void serialize_applications(struct sbuf *out, const openxcvr_unified_applications_list *list) {
    size_t i;
    assert(list->count == 0 || list->items);
    sbuf_str(out, "[");
    for (i = 0; i < list->count; ++i) {
        const openxcvr_unified_applications_record *app = &list->items[i];
        int first = 1;
        if (i) { sbuf_str(out, ","); }
        sbuf_str(out, "{");
#define APP_TEXT(member) do { \
    if (app->member.data) { sbuf_member(out, &first, #member); sbuf_text(out, &app->member); } \
} while (0)
#define APP_COUNT(member) do { \
    if (app->has_##member) { sbuf_member(out, &first, #member); sbuf_uint(out, app->member); } \
} while (0)
        APP_COUNT(application_number);
        APP_COUNT(compliance_bit);
        APP_COUNT(compliance_byte);
        APP_COUNT(compliance_code);
        APP_TEXT(compliance_name);
        APP_TEXT(compliance_namespace);
        APP_TEXT(declaration_kind);
        APP_COUNT(host_interface_code);
        APP_COUNT(host_interface_group);
        APP_TEXT(host_interface_name);
        APP_TEXT(host_interface_namespace);
        APP_COUNT(host_lane_count);
        APP_COUNT(media_interface_code);
        APP_COUNT(media_interface_group);
        APP_TEXT(media_interface_name);
        APP_TEXT(media_interface_namespace);
        APP_COUNT(media_lane_count);
        APP_COUNT(media_type_code);
#undef APP_COUNT
#undef APP_TEXT
        sbuf_str(out, "}");
    }
    sbuf_str(out, "]");
}

static void serialize_media(struct sbuf *out, const openxcvr_unified_media *media) {
    int first = 1;
    assert(media->size == sizeof(*media) && media->version == OPENXCVR_UNIFIED_MEDIA_VERSION);
    sbuf_str(out, "{\"area\":\"media\",\"standard\":");
    serialize_standard(out, &media->standard);
    sbuf_str(out, ",\"values\":{");
    if (media->has_applications) {
        sbuf_member(out, &first, "applications");
        serialize_applications(out, &media->applications);
    }
    if (media->has_connector) {
        sbuf_member(out, &first, "connector");
        serialize_enum(out, &media->connector.name, connector_name(media->connector.value));
    }
    if (media->has_host_lane_count) {
        sbuf_member(out, &first, "host_lane_count");
        sbuf_uint(out, media->host_lane_count);
    }
    if (media->has_max_power_w) {
        sbuf_member(out, &first, "max_power_w");
        sbuf_quantity(out, media->max_power_w);
    }
    if (media->has_media_lane_count) {
        sbuf_member(out, &first, "media_lane_count");
        sbuf_uint(out, media->media_lane_count);
    }
    if (media->has_media_technology) {
        sbuf_member(out, &first, "media_technology");
        serialize_enum(out, &media->media_technology.name, media_technology_name(media->media_technology.value));
    }
    if (media->has_media_type) {
        sbuf_member(out, &first, "media_type");
        serialize_enum(out, &media->media_type.name, media_type_name(media->media_type.value));
    }
    if (media->has_power_class) {
        sbuf_member(out, &first, "power_class");
        sbuf_uint(out, media->power_class);
    }
    if (media->has_reach) {
        sbuf_member(out, &first, "reach");
        serialize_reach(out, &media->reach);
    }
    if (media->has_rx_cdr_bypass_supported) {
        sbuf_member(out, &first, "rx_cdr_bypass_supported");
        sbuf_str(out, media->rx_cdr_bypass_supported ? "true" : "false");
    }
    if (media->has_rx_cdr_supported) {
        sbuf_member(out, &first, "rx_cdr_supported");
        sbuf_str(out, media->rx_cdr_supported ? "true" : "false");
    }
    if (media->has_tx_cdr_bypass_supported) {
        sbuf_member(out, &first, "tx_cdr_bypass_supported");
        sbuf_str(out, media->tx_cdr_bypass_supported ? "true" : "false");
    }
    if (media->has_tx_cdr_supported) {
        sbuf_member(out, &first, "tx_cdr_supported");
        sbuf_str(out, media->tx_cdr_supported ? "true" : "false");
    }
    if (media->has_wavelength_nm) {
        sbuf_member(out, &first, "wavelength_nm");
        sbuf_quantity(out, media->wavelength_nm);
    }
    if (media->has_wavelength_tolerance_nm) {
        sbuf_member(out, &first, "wavelength_tolerance_nm");
        sbuf_quantity(out, media->wavelength_tolerance_nm);
    }
    sbuf_str(out, "}}");
}

static const char *health_verdict_name(openxcvr_unified_health_verdict code) {
    switch (code) {
    case OPENXCVR_UNIFIED_HEALTH_VERDICT_OK: return "ok";
    case OPENXCVR_UNIFIED_HEALTH_VERDICT_WARNING: return "warning";
    case OPENXCVR_UNIFIED_HEALTH_VERDICT_ALARM: return "alarm";
    default: abort();
    }
}

static const char *health_bound_name(openxcvr_unified_tripped_bound code) {
    switch (code) {
    case OPENXCVR_UNIFIED_TRIPPED_BOUND_HIGH_ALARM: return "high_alarm";
    case OPENXCVR_UNIFIED_TRIPPED_BOUND_LOW_ALARM: return "low_alarm";
    case OPENXCVR_UNIFIED_TRIPPED_BOUND_HIGH_WARNING: return "high_warning";
    case OPENXCVR_UNIFIED_TRIPPED_BOUND_LOW_WARNING: return "low_warning";
    default: abort();
    }
}

static void sbuf_dbm(struct sbuf *out, openxcvr_unified_dbm value) {
    if (value.no_power) { sbuf_str(out, "{\"no_power\":true}"); }
    else {
        sbuf_str(out, "{\"dbm\":");
        sbuf_quantity(out, value.dbm);
        sbuf_str(out, "}");
    }
}

static void serialize_readings(struct sbuf *out, const openxcvr_unified_readings *readings) {
    int first = 1;
    assert(readings->size == sizeof(*readings) && readings->version == OPENXCVR_UNIFIED_READINGS_VERSION);
    sbuf_str(out, "{\"area\":\"readings\",\"standard\":");
    serialize_standard(out, &readings->standard);
    sbuf_str(out, ",\"values\":{");
#define READING_MODULE(name) do { \
    if (readings->has_##name) { sbuf_member(out, &first, #name); sbuf_quantity(out, readings->name); } \
} while (0)
#define READING_LANES(name, print) do { \
    if (readings->has_##name) { \
        sbuf_member(out, &first, #name); \
        sbuf_str(out, "["); \
        for (size_t i = 0; i < readings->name.count; ++i) { \
            if (i != 0) { sbuf_str(out, ","); } \
            sbuf_str(out, "{\"lane\":"); \
            sbuf_uint(out, readings->name.items[i].lane); \
            sbuf_str(out, ",\"value\":"); \
            print(out, readings->name.items[i].value); \
            sbuf_str(out, "}"); \
        } \
        sbuf_str(out, "]"); \
    } \
} while (0)
    READING_MODULE(laser_temperature_c);
    READING_LANES(rx_power_dbm, sbuf_dbm);
    READING_MODULE(supply_voltage_v);
    READING_MODULE(tec_current_ma);
    READING_MODULE(temperature_c);
    READING_LANES(tx_bias_ma, sbuf_quantity);
    READING_LANES(tx_power_dbm, sbuf_dbm);
#undef READING_MODULE
#undef READING_LANES
    sbuf_str(out, "}}");
}

/* Standalone typed serializer: fields come from the public v1 result, not
 * the core's JSON. A missing/wrong flag, lane or code fails the golden. */
#define WRITE_HEALTH_BOUND(member, print) do { \
    if (record->has_##member) { sbuf_member(out, &first, #member); print(out, record->member); } \
} while (0)
#define HEALTH_RECORD(field, print) \
static void serialize_##field(struct sbuf *out, const openxcvr_unified_##field##_record *record) { \
    int first = 1; \
    sbuf_str(out, "{"); \
    WRITE_HEALTH_BOUND(high_alarm, print); \
    WRITE_HEALTH_BOUND(high_warning, print); \
    WRITE_HEALTH_BOUND(low_alarm, print); \
    WRITE_HEALTH_BOUND(low_warning, print); \
    if (record->has_tripped_bound) { \
        sbuf_member(out, &first, "tripped_bound"); \
        serialize_enum(out, &record->tripped_bound.name, health_bound_name(record->tripped_bound.value)); \
    } \
    if (record->has_verdict) { \
        sbuf_member(out, &first, "verdict"); \
        serialize_enum(out, &record->verdict.name, health_verdict_name(record->verdict.value)); \
    } \
    sbuf_str(out, "}"); \
}
HEALTH_RECORD(laser_temperature_c_health, sbuf_quantity)
HEALTH_RECORD(rx_power_dbm_health, sbuf_dbm)
HEALTH_RECORD(supply_voltage_v_health, sbuf_quantity)
HEALTH_RECORD(tec_current_ma_health, sbuf_quantity)
HEALTH_RECORD(temperature_c_health, sbuf_quantity)
HEALTH_RECORD(tx_bias_ma_health, sbuf_quantity)
HEALTH_RECORD(tx_power_dbm_health, sbuf_dbm)
#undef HEALTH_RECORD
#undef WRITE_HEALTH_BOUND

static void serialize_health(struct sbuf *out, const openxcvr_unified_health *health) {
    int first = 1;
    assert(health->size == sizeof(*health) && health->version == OPENXCVR_UNIFIED_HEALTH_VERSION);
    sbuf_str(out, "{\"area\":\"health\",\"standard\":");
    serialize_standard(out, &health->standard);
    sbuf_str(out, ",\"values\":{");
#define HEALTH_MODULE(name) do { \
    if (health->has_##name) { sbuf_member(out, &first, #name); serialize_##name(out, &health->name); } \
} while (0)
#define HEALTH_LANES(name) do { \
    if (health->has_##name) { \
        sbuf_member(out, &first, #name); \
        sbuf_str(out, "["); \
        for (size_t i = 0; i < health->name.count; ++i) { \
            if (i != 0) { sbuf_str(out, ","); } \
            sbuf_str(out, "{\"lane\":"); \
            sbuf_uint(out, health->name.items[i].lane); \
            sbuf_str(out, ",\"value\":"); \
            serialize_##name(out, &health->name.items[i].value); \
            sbuf_str(out, "}"); \
        } \
        sbuf_str(out, "]"); \
    } \
} while (0)
    HEALTH_MODULE(laser_temperature_c_health);
    HEALTH_LANES(rx_power_dbm_health);
    HEALTH_MODULE(supply_voltage_v_health);
    HEALTH_MODULE(tec_current_ma_health);
    HEALTH_MODULE(temperature_c_health);
    HEALTH_LANES(tx_bias_ma_health);
    HEALTH_LANES(tx_power_dbm_health);
#undef HEALTH_MODULE
#undef HEALTH_LANES
    sbuf_str(out, "}}");
}

static const char *state_name(int32_t value, const char *const *names, size_t count) {
    assert(value >= 0 && (size_t)value < count);
    return names[value];
}

static const char *module_state_name(openxcvr_unified_module_state value) {
    static const char *const names[] = {NULL, "low_power", "powering_up", "ready", "powering_down", "fault"};
    return state_name(value, names, sizeof(names) / sizeof(*names));
}

static const char *data_path_state_name(openxcvr_unified_data_path_state value) {
    static const char *const names[] = {NULL, "deactivated", "initializing", "deinitializing", "activated",
        "tx_turning_on", "tx_turning_off", "initialized"};
    return state_name(value, names, sizeof(names) / sizeof(*names));
}

#define STATUS_FLAG(member) do { \
    if (value->has_##member) { \
        sbuf_member(out, &first, #member); \
        sbuf_str(out, value->member ? "true" : "false"); \
    } \
} while (0)
#define STATUS_LANES(member, body) do { \
    if (value->has_##member) { \
        sbuf_member(out, &first, #member); \
        assert(value->member.items || value->member.count == 0); \
        sbuf_str(out, "["); \
        for (size_t i = 0; i < value->member.count; ++i) { \
            if (i) { sbuf_str(out, ","); } \
            sbuf_str(out, "{\"lane\":"); \
            sbuf_uint(out, value->member.items[i].lane); \
            sbuf_str(out, ",\"value\":"); \
            body; \
            sbuf_str(out, "}"); \
        } \
        sbuf_str(out, "]"); \
    } \
} while (0)
#define STATUS_FLAG_LANES(member) STATUS_LANES(member, sbuf_str(out, value->member.items[i].value ? "true" : "false"))

static void serialize_status(struct sbuf *out, const openxcvr_unified_status *value) {
    int first = 1;
    assert(value->size == sizeof(*value) && value->version == OPENXCVR_UNIFIED_STATUS_VERSION);
    sbuf_str(out, "{\"area\":\"status\",\"standard\":");
    serialize_standard(out, &value->standard);
    sbuf_str(out, ",\"values\":{");
    STATUS_LANES(data_path_state, serialize_enum(out, &value->data_path_state.items[i].value.name,
        data_path_state_name(value->data_path_state.items[i].value.value)));
    STATUS_FLAG(low_power);
    if (value->has_module_state) {
        sbuf_member(out, &first, "module_state");
        serialize_enum(out, &value->module_state.name, module_state_name(value->module_state.value));
    }
    STATUS_FLAG_LANES(rx_cdr_lol);
    STATUS_FLAG_LANES(rx_los);
    STATUS_FLAG_LANES(tx_cdr_lol);
    STATUS_FLAG_LANES(tx_disabled);
    STATUS_FLAG_LANES(tx_fault);
    STATUS_FLAG_LANES(tx_los);
    sbuf_str(out, "}}");
}

static void serialize_latched_flags(struct sbuf *out, const openxcvr_unified_latched_flags *value) {
    int first = 1;
    assert(value->size == sizeof(*value) && value->version == OPENXCVR_UNIFIED_LATCHED_FLAGS_VERSION);
    sbuf_str(out, "{\"area\":\"latched_flags\",\"standard\":");
    serialize_standard(out, &value->standard);
    sbuf_str(out, ",\"values\":{");
    STATUS_FLAG(aux1_high_alarm_flag);
    STATUS_FLAG(aux1_high_warning_flag);
    STATUS_FLAG(aux1_low_alarm_flag);
    STATUS_FLAG(aux1_low_warning_flag);
    STATUS_FLAG(aux2_high_alarm_flag);
    STATUS_FLAG(aux2_high_warning_flag);
    STATUS_FLAG(aux2_low_alarm_flag);
    STATUS_FLAG(aux2_low_warning_flag);
    STATUS_FLAG(aux3_high_alarm_flag);
    STATUS_FLAG(aux3_high_warning_flag);
    STATUS_FLAG(aux3_low_alarm_flag);
    STATUS_FLAG(aux3_low_warning_flag);
    STATUS_FLAG(custom_high_alarm_flag);
    STATUS_FLAG(custom_high_warning_flag);
    STATUS_FLAG(custom_low_alarm_flag);
    STATUS_FLAG(custom_low_warning_flag);
    STATUS_FLAG_LANES(latched_rx_cdr_lol);
    STATUS_FLAG_LANES(latched_rx_los);
    STATUS_FLAG_LANES(latched_tx_cdr_lol);
    STATUS_FLAG_LANES(latched_tx_fault);
    STATUS_FLAG_LANES(latched_tx_los);
    STATUS_FLAG_LANES(rx_power_high_alarm_flag);
    STATUS_FLAG_LANES(rx_power_high_warning_flag);
    STATUS_FLAG_LANES(rx_power_low_alarm_flag);
    STATUS_FLAG_LANES(rx_power_low_warning_flag);
    STATUS_FLAG(supply_voltage_high_alarm_flag);
    STATUS_FLAG(supply_voltage_high_warning_flag);
    STATUS_FLAG(supply_voltage_low_alarm_flag);
    STATUS_FLAG(supply_voltage_low_warning_flag);
    STATUS_FLAG(temperature_high_alarm_flag);
    STATUS_FLAG(temperature_high_warning_flag);
    STATUS_FLAG(temperature_low_alarm_flag);
    STATUS_FLAG(temperature_low_warning_flag);
    STATUS_FLAG_LANES(tx_bias_high_alarm_flag);
    STATUS_FLAG_LANES(tx_bias_high_warning_flag);
    STATUS_FLAG_LANES(tx_bias_low_alarm_flag);
    STATUS_FLAG_LANES(tx_bias_low_warning_flag);
    STATUS_FLAG_LANES(tx_power_high_alarm_flag);
    STATUS_FLAG_LANES(tx_power_high_warning_flag);
    STATUS_FLAG_LANES(tx_power_low_alarm_flag);
    STATUS_FLAG_LANES(tx_power_low_warning_flag);
    sbuf_str(out, "}}");
}
#undef STATUS_FLAG_LANES
#undef STATUS_LANES
#undef STATUS_FLAG

#define RECORD_MEMBER(member, encode) do { \
    if (record->has_##member) { sbuf_member(out, &first, #member); encode(out, record->member); } \
} while (0)

static void serialize_vdm_observable(struct sbuf *out, const openxcvr_unified_vdm_observables_record *record) {
    int first = 1;
    sbuf_str(out, "{");
    RECORD_MEMBER(high_alarm, sbuf_quantity);
    RECORD_MEMBER(high_warning, sbuf_quantity);
    RECORD_MEMBER(instance, sbuf_uint);
    RECORD_MEMBER(low_alarm, sbuf_quantity);
    RECORD_MEMBER(low_warning, sbuf_quantity);
    RECORD_MEMBER(monitored_resource, sbuf_uint);
    RECORD_MEMBER(observable_type, sbuf_uint);
    RECORD_MEMBER(sample, sbuf_quantity);
    if (record->sample_encoding.data) {
        sbuf_member(out, &first, "sample_encoding");
        sbuf_text(out, &record->sample_encoding);
    }
    RECORD_MEMBER(sample_raw, sbuf_uint);
    RECORD_MEMBER(threshold_set, sbuf_uint);
    sbuf_str(out, "}");
}

static void serialize_monitoring(struct sbuf *out, const openxcvr_unified_monitoring *value) {
    assert(value->size == sizeof(*value) && value->version == OPENXCVR_UNIFIED_MONITORING_VERSION);
    /* Selector-only diagnostics must never leak into the passive result. */
    assert(!value->has_host_side_ber && !value->has_media_side_ber &&
           !value->has_host_side_error_count && !value->has_host_side_bit_count &&
           !value->has_media_side_error_count && !value->has_media_side_bit_count &&
           !value->has_host_side_snr_db && !value->has_media_side_snr_db &&
           !value->has_gated_host_side_ber && !value->has_gated_media_side_ber &&
           !value->has_gated_host_side_error_count && !value->has_gated_host_side_bit_count &&
           !value->has_gated_media_side_error_count && !value->has_gated_media_side_bit_count);
    sbuf_str(out, "{\"area\":\"monitoring\",\"standard\":");
    serialize_standard(out, &value->standard);
    sbuf_str(out, ",\"values\":{");
    if (value->has_vdm_observables) {
        assert(value->vdm_observables.items || !value->vdm_observables.count);
        sbuf_str(out, "\"vdm_observables\":[");
        for (size_t i = 0; i < value->vdm_observables.count; i++) {
            if (i) { sbuf_str(out, ","); }
            serialize_vdm_observable(out, &value->vdm_observables.items[i]);
        }
        sbuf_str(out, "]");
    }
    sbuf_str(out, "}}");
}

static void sbuf_flag(struct sbuf *out, bool value) { sbuf_str(out, value ? "true" : "false"); }

static void serialize_firmware_mechanism(struct sbuf *out, openxcvr_unified_firmware_transfer_mechanism_value value) {
    static const char *const names[] = {NULL, "not_supported", "lpl", "epl", "lpl_and_epl"};
    serialize_enum(out, &value.name, state_name(value.value, names, sizeof(names) / sizeof(*names)));
}

static void serialize_firmware_restart(struct sbuf *out, openxcvr_unified_firmware_restart_behavior_value value) {
    static const char *const names[] = {NULL, "reset", "best_effort"};
    serialize_enum(out, &value.name, state_name(value.value, names, sizeof(names) / sizeof(*names)));
}

static void serialize_firmware_management(struct sbuf *out, const openxcvr_unified_firmware_management_record *record) {
    int first = 1;
    sbuf_str(out, "{");
    RECORD_MEMBER(abort_cmd, sbuf_flag);
    RECORD_MEMBER(bank_a_supported, sbuf_flag);
    RECORD_MEMBER(bank_b_supported, sbuf_flag);
    RECORD_MEMBER(cdb_download_supported, sbuf_flag);
    RECORD_MEMBER(copy_cmd, sbuf_flag);
    RECORD_MEMBER(erased_byte, sbuf_uint);
    RECORD_MEMBER(fixed_bank_supported, sbuf_flag);
    RECORD_MEMBER(fixed_load_provides_service, sbuf_flag);
    RECORD_MEMBER(hitless_restart, serialize_firmware_restart);
    RECORD_MEMBER(image_readback, sbuf_flag);
    RECORD_MEMBER(max_duration_abort_ms, sbuf_quantity);
    RECORD_MEMBER(max_duration_complete_ms, sbuf_quantity);
    RECORD_MEMBER(max_duration_copy_ms, sbuf_quantity);
    RECORD_MEMBER(max_duration_start_ms, sbuf_quantity);
    RECORD_MEMBER(max_duration_write_ms, sbuf_quantity);
    RECORD_MEMBER(read_mechanism, serialize_firmware_mechanism);
    RECORD_MEMBER(read_write_length_extension, sbuf_uint);
    RECORD_MEMBER(skipping_erased_blocks, sbuf_flag);
    RECORD_MEMBER(start_cmd_payload_size, sbuf_uint);
    RECORD_MEMBER(write_mechanism, serialize_firmware_mechanism);
    sbuf_str(out, "}");
}

static void serialize_firmware(struct sbuf *out, const openxcvr_unified_firmware *value) {
    int first = 1;
    assert(value->size == sizeof(*value) && value->version == OPENXCVR_UNIFIED_FIRMWARE_VERSION);
    sbuf_str(out, "{\"area\":\"firmware\",\"standard\":");
    serialize_standard(out, &value->standard);
    sbuf_str(out, ",\"values\":{");
#define FIRMWARE_VERSION(member, build) do { \
    if (value->has_##member) { \
        sbuf_member(out, &first, #member); \
        const openxcvr_unified_##member##_record *record = &value->member; \
        int first = 1; \
        sbuf_str(out, "{"); \
        build; \
        RECORD_MEMBER(major, sbuf_uint); \
        RECORD_MEMBER(minor, sbuf_uint); \
        sbuf_str(out, "}"); \
    } \
} while (0)
    /* Canonical (RFC 8785) key order: firmware_fixed_image < firmware_image_a. */
    FIRMWARE_VERSION(firmware_fixed_image, RECORD_MEMBER(build, sbuf_uint));
    FIRMWARE_VERSION(firmware_image_a, RECORD_MEMBER(build, sbuf_uint));
    FIRMWARE_VERSION(firmware_image_b, RECORD_MEMBER(build, sbuf_uint));
    if (value->has_firmware_management) {
        sbuf_member(out, &first, "firmware_management");
        serialize_firmware_management(out, &value->firmware_management);
    }
    FIRMWARE_VERSION(inactive_firmware, (void)0);
    FIRMWARE_VERSION(running_firmware, RECORD_MEMBER(build, sbuf_uint));
#undef FIRMWARE_VERSION
    sbuf_str(out, "}}");
}
#undef RECORD_MEMBER

static void serialize_summary(struct sbuf *out, const openxcvr_unified_summary *value) {
    int first = 1;
    assert(value->size == sizeof(*value) && value->version == OPENXCVR_UNIFIED_SUMMARY_VERSION);
    sbuf_str(out, "{");
#define SUMMARY_AREA(name) do { \
    if (value->name != NULL) { sbuf_member(out, &first, #name); serialize_##name(out, value->name); } \
} while (0)
    SUMMARY_AREA(health);
    SUMMARY_AREA(identity);
    SUMMARY_AREA(media);
    SUMMARY_AREA(readings);
    sbuf_member(out, &first, "standard");
    serialize_standard(out, &value->standard);
    SUMMARY_AREA(status);
#undef SUMMARY_AREA
    sbuf_str(out, "}");
}

static void serialize_error(struct sbuf *out, const openxcvr_unified_error *error) {
    assert(error->size == sizeof(*error));
    sbuf_str(out, "{\"kind\":\"");
    sbuf_str(out, kind_name(error->kind));
    sbuf_str(out, "\",\"message\":");
    sbuf_text(out, &error->message);
    if (error->subject.data != NULL) {
        sbuf_str(out, ",\"subject\":");
        sbuf_text(out, &error->subject);
    }
    sbuf_str(out, "}");
}

/* ── corpus discovery: fixtures as they grow ─────────────────────────────── */

struct family_spec {
    const char *name;
    int32_t code;
    int is_sff;
};

static const struct family_spec families[] = {
    {"cmis", OPENXCVR_UNIFIED_FAMILY_CMIS, 0},
    {"sff-8636", OPENXCVR_UNIFIED_FAMILY_SFF_8636, 1},
    {"sff-8472", OPENXCVR_UNIFIED_FAMILY_SFF_8472, 1},
};

static char *copy_stem(const char *name, size_t suffix) {
    size_t len = strlen(name) - suffix;
    char *stem = malloc(len + 1);
    assert(stem);
    memcpy(stem, name, len);
    stem[len] = '\0';
    return stem;
}

static int ends_with(const char *name, const char *suffix) {
    size_t n = strlen(name), s = strlen(suffix);
    return n > s && strcmp(name + n - s, suffix) == 0;
}

static int compare_stems(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

/* One entry per capture stem: each stem owns exactly one .lower.bin or .a0h.bin. */
static char **fixture_stems(const char *root, const struct family_spec *family, size_t *count) {
    char path[4096];
    char **stems = NULL;
    size_t n = 0;
#ifdef _WIN32
    intptr_t dir;
    struct _finddata_t entry;
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s/*", root, family->name) > 0);
    dir = _findfirst(path, &entry);
    assert(dir != -1);
    do {
        const char *name = entry.name;
#else
    DIR *dir;
    struct dirent *entry;
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s", root, family->name) > 0);
    dir = opendir(path);
    assert(dir);
    while ((entry = readdir(dir)) != NULL) {
        const char *name = entry->d_name;
#endif
        size_t suffix = 0;
        if (ends_with(name, ".lower.bin")) { suffix = strlen(".lower.bin"); }
        else if (ends_with(name, ".a0h.bin")) { suffix = strlen(".a0h.bin"); }
        if (suffix == 0) { continue; }
        stems = realloc(stems, (n + 1) * sizeof(*stems));
        assert(stems);
        stems[n++] = copy_stem(name, suffix);
#ifdef _WIN32
    } while (_findnext(dir, &entry) == 0);
    _findclose(dir);
#else
    }
    closedir(dir);
#endif
    assert(n > 0);
    qsort(stems, n, sizeof(*stems), compare_stems);
    *count = n;
    return stems;
}

static uint8_t *read_file(const char *path, size_t *len) {
    FILE *file = fopen(path, "rb");
    long size;
    uint8_t *data;
    if (!file) { perror(path); abort(); }
    assert(fseek(file, 0, SEEK_END) == 0);
    size = ftell(file);
    assert(size >= 0);
    assert(fseek(file, 0, SEEK_SET) == 0);
    data = malloc((size_t)size + 1);
    assert(data);
    assert(fread(data, 1, (size_t)size, file) == (size_t)size);
    assert(fclose(file) == 0);
    data[size] = 0;
    *len = (size_t)size;
    return data;
}

/* The goldens were written on Linux, where they match byte for byte. A dBm value comes from
 * the log10 of the platform, which may give another last digit elsewhere, so there a number
 * may differ by 1e-12. */
static int same_golden(const char *got, const char *golden) {
#ifdef __linux__
    return strcmp(got, golden) == 0;
#else
    static const char number[] = "0123456789.+-e";
    const char *g = got, *w = golden;
    while (*g || *w) {
        const char *g_differs = g, *w_differs = w;
        char *g_end, *w_end;
        double a, b;
        if (*g == *w) { ++g; ++w; continue; }
        while (g > got && strchr(number, g[-1])) { --g; --w; }
        a = strtod(g, &g_end);
        b = strtod(w, &w_end);
        if (g_end < g_differs || w_end < w_differs || (g_end == g_differs && w_end == w_differs) ||
            !(a - b <= 1e-12 && b - a <= 1e-12)) { return 0; }
        g = g_end;
        w = w_end;
    }
    return 1;
#endif
}

static void compare_golden(struct sbuf *out, const char *path) {
    size_t len = 0;
    uint8_t *golden = read_file(path, &len);
    if (strlen((const char *)golden) != len || !same_golden(out->data, (const char *)golden)) {
        fprintf(stderr, "%s:\nwant %.*s\n got %s\n", path, (int)len, (const char *)golden, out->data);
        abort();
    }
    free(out->data);
    *out = (struct sbuf){NULL, 0, 0};
    free(golden);
}

static void require_no_golden(const char *path) {
#ifdef _WIN32
    struct _stat info;
    if (_stat(path, &info) == 0 || errno != ENOENT) {
#else
    struct stat info;
    if (lstat(path, &info) == 0 || errno != ENOENT) {
#endif
        fprintf(stderr, "%s: expected no golden\n", path);
        abort();
    }
}

/* The compliance/revision byte: A0h byte 94 for SFF-8472, lower byte 1 otherwise. */
static uint8_t revision_byte(const char *root, const struct family_spec *family, const char *stem) {
    char path[4096];
    const char *suffix = family->is_sff && family->code == OPENXCVR_UNIFIED_FAMILY_SFF_8472 ? ".a0h.bin" : ".lower.bin";
    size_t offset = family->code == OPENXCVR_UNIFIED_FAMILY_SFF_8472 ? 94 : 1;
    size_t len = 0;
    uint8_t *data;
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s/%s%s", root, family->name, stem, suffix) > 0);
    data = read_file(path, &len);
    assert(len > offset);
    { uint8_t value = data[offset]; free(data); return value; }
}

static void check_fixture(const char *root, const struct family_spec *family, const char *stem,
                          unsigned long *opened, unsigned long *rejected) {
    char fixture[4096], identity_golden[4096], media_golden[4096], health_golden[4096], error_golden[4096];
    char status_golden[4096], latched_flags_golden[4096], summary_golden[4096];
    char monitoring_golden[4096], firmware_golden[4096];
    struct sbuf out = {NULL, 0, 0};
    openxcvr_unified_options options;
    openxcvr_unified_xcvr *handle = NULL;
    openxcvr_unified_error *error = NULL;
    uint8_t byte = revision_byte(root, family, stem);
    int32_t status;
    assert(snprintf(fixture, sizeof(fixture), "%s/tests/fixtures/%s/%s", root, family->name, stem) > 0);
    assert(snprintf(identity_golden, sizeof(identity_golden), "%s/tests/golden/unified/%s/%s.identity.json",
                    root, family->name, stem) > 0);
    assert(snprintf(media_golden, sizeof(media_golden), "%s/tests/golden/unified/%s/%s.media.json",
                    root, family->name, stem) > 0);
    assert(snprintf(health_golden, sizeof(health_golden), "%s/tests/golden/unified/%s/%s.health.json",
                    root, family->name, stem) > 0);
    assert(snprintf(error_golden, sizeof(error_golden), "%s/tests/golden/unified/%s/%s.open-error.json",
                    root, family->name, stem) > 0);

    assert(snprintf(status_golden, sizeof(status_golden), "%s/tests/golden/unified/%s/%s.status.json",
                    root, family->name, stem) > 0);
    assert(snprintf(latched_flags_golden, sizeof(latched_flags_golden), "%s/tests/golden/unified/%s/%s.latched_flags.json",
                    root, family->name, stem) > 0);

    assert(snprintf(summary_golden, sizeof(summary_golden), "%s/tests/golden/unified/%s/%s.summary.json",
                    root, family->name, stem) > 0);

    assert(snprintf(monitoring_golden, sizeof(monitoring_golden), "%s/tests/golden/unified/%s/%s.monitoring.json",
                    root, family->name, stem) > 0);
    assert(snprintf(firmware_golden, sizeof(firmware_golden), "%s/tests/golden/unified/%s/%s.firmware.json",
                    root, family->name, stem) > 0);

    /* 0x00 is a defined "unspecified compliance" code in both SFF families:
     * decoding it needs the explicit opt-in, never a silent fallback. */
    memset(&options, 0, sizeof(options));
    options.size = sizeof(options);
    options.assume_nearest_revision = family->is_sff && byte == 0;
    status = openxcvr_unified_open_path(fixture, &options, &handle, &error);
    if (status == 0) {
        openxcvr_unified_identity *identity = NULL;
        openxcvr_unified_media *media = NULL;
        assert(handle != NULL && error == NULL);
        require_no_golden(error_golden);
        assert(openxcvr_unified_read_identity(handle, &identity, &error) == 0 && error == NULL);
        serialize_identity(&out, identity);
        compare_golden(&out, identity_golden);
        openxcvr_unified_identity_free(identity);

        assert(openxcvr_unified_read_media(handle, &media, &error) == 0 && error == NULL);
        serialize_media(&out, media);
        compare_golden(&out, media_golden);
        openxcvr_unified_media_free(media);
        openxcvr_unified_health *health = NULL;
        status = openxcvr_unified_read_health(handle, &health, &error);
        if (status == 0) {
            assert(health && error == NULL);
            serialize_health(&out, health);
            openxcvr_unified_health_free(health);
        } else {
            assert(status == OPENXCVR_UNIFIED_ERROR_KIND_UNSUPPORTED);
            assert(health == NULL && error != NULL && error->kind == status);
            serialize_error(&out, error);
            openxcvr_unified_error_free(error);
        }
        compare_golden(&out, health_golden);
#define COMPARE_AREA(area, call) do { \
    openxcvr_unified_##area *value = NULL; \
    error = NULL; \
    status = openxcvr_unified_read_##call(handle, &value, &error); \
    if (status == 0) { \
        assert(value && !error); \
        serialize_##area(&out, value); \
        openxcvr_unified_##area##_free(value); \
    } else { \
        assert(!value && error && status == error->kind); \
        assert(status == OPENXCVR_UNIFIED_ERROR_KIND_UNSUPPORTED || \
               status == OPENXCVR_UNIFIED_ERROR_KIND_NOT_SUPPLIED || \
               status == OPENXCVR_UNIFIED_ERROR_KIND_STATE_CHANGING_READ || \
               status == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_DATA); \
        serialize_error(&out, error); \
        openxcvr_unified_error_free(error); \
    } \
    compare_golden(&out, area##_golden); \
} while (0)
        COMPARE_AREA(status, status);
        COMPARE_AREA(latched_flags, latched_flags);
        char *json = NULL;
        size_t len = 0;
#define COMPARE_JSON_AREA(area, call) do { \
    json = NULL; \
    len = 0; \
    int32_t json_status = openxcvr_unified_read_##call##_json(handle, &json, &len); \
    assert(json != NULL && json_status == status); \
    sbuf_add(&out, json, len); \
    openxcvr_unified_string_free(json); \
    compare_golden(&out, area##_golden); \
} while (0)
        COMPARE_AREA(monitoring, vdm);
        COMPARE_JSON_AREA(monitoring, vdm);
        COMPARE_AREA(firmware, firmware);
        COMPARE_JSON_AREA(firmware, firmware);
        COMPARE_AREA(summary, summary);
        COMPARE_JSON_AREA(summary, summary);
#undef COMPARE_JSON_AREA
#undef COMPARE_AREA
        openxcvr_unified_close(handle);
        printf("parity ok: %s/%s identity, media, health, status, latched flags, monitoring, firmware and summary%s\n", family->name, stem,
               options.assume_nearest_revision ? " (assumed 0x00)" : "");
        (*opened)++;
    } else {
        assert(status == OPENXCVR_UNIFIED_ERROR_KIND_UNKNOWN_REVISION);
        assert(handle == NULL && error != NULL);
        assert(error->kind == OPENXCVR_UNIFIED_ERROR_KIND_UNKNOWN_REVISION);
        require_no_golden(identity_golden);
        require_no_golden(media_golden);
        require_no_golden(health_golden);
        require_no_golden(status_golden);
        require_no_golden(latched_flags_golden);
        require_no_golden(summary_golden);
        require_no_golden(monitoring_golden);
        require_no_golden(firmware_golden);
        serialize_error(&out, error);
        compare_golden(&out, error_golden);
        openxcvr_unified_error_free(error);
        printf("parity ok: %s/%s refused (unknown_revision)\n", family->name, stem);
        (*rejected)++;
    }
}

/* Not a module read. The Rust FFI test projects Value::Count(1ull<<60)
 * onto date_code.year. Here the public member itself must be an 8-byte
 * uint64_t that stores that exact value. 2^64 does not fit in the member. */
static void check_public_count_member_width(void) {
    openxcvr_unified_identity identity;
    uint64_t got;
    memset(&identity, 0, sizeof identity);
    if (sizeof identity.date_code.year != 8 ||
        sizeof identity.date_code.year != sizeof(uint64_t)) {
        fprintf(stderr,
                "date_code.year width %zu, uint64_t width %zu; want 8\n",
                sizeof identity.date_code.year, sizeof(uint64_t));
        abort();
    }
    identity.has_date_code = true;
    identity.date_code.has_year = true;
    identity.date_code.year = (uint64_t)1 << 60;
    got = identity.date_code.year;
    if (!identity.has_date_code || !identity.date_code.has_year ||
        got != 1152921504606846976ULL) {
        fprintf(stderr,
                "date_code.year presence has_date_code=%d has_year=%d value %llu, want 1152921504606846976 (1<<60)\n",
                (int)identity.has_date_code, (int)identity.date_code.has_year,
                (unsigned long long)got);
        abort();
    }
    printf("count member date_code.year width %zu holds %llu (1<<60)\n",
           sizeof identity.date_code.year, (unsigned long long)got);
}

/* Named getter cross-checks, separate from the typed area parity above. */
static void check_advertised_max_power(const char *root) {
    char path[4096], *json = NULL;
    size_t len = 0;
    openxcvr_unified_xcvr *handle = NULL;
    openxcvr_unified_media *media = NULL;
    openxcvr_unified_error *error = NULL;
    const char named[] = "{\"concept\":\"max_power_w\",\"standard\":{\"assumed\":false,"
        "\"decoded_revision\":\"4.0\",\"family\":\"cmis\",\"reported_revision\":64},\"value\":17}";
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/cmis/fboss-cmis-4-0-osfp-2x400g-dr4", root) > 0);
    assert(openxcvr_unified_open_path(path, NULL, &handle, &error) == 0 && error == NULL);
    assert(openxcvr_unified_read_media(handle, &media, &error) == 0 && error == NULL);
    assert(media->has_max_power_w && media->max_power_w == 17.0);
    assert(openxcvr_unified_get_value_json(handle, OPENXCVR_UNIFIED_CONCEPT_MAX_POWER_W, &json, &len) == 0);
    assert(len == sizeof(named) - 1 && memcmp(json, named, len) == 0);
    openxcvr_unified_string_free(json);
    openxcvr_unified_media_free(media);
    openxcvr_unified_close(handle);

    /* SFF-8636 2.12: the fixture's 00h at lower[107] means no report. */
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/sff-8636/synthetic-sff8636-rev2-12", root) > 0);
    assert(openxcvr_unified_open_path(path, NULL, &handle, &error) == 0 && error == NULL);
    assert(openxcvr_unified_read_media(handle, &media, &error) == 0 && error == NULL);
    assert(!media->has_max_power_w);
    openxcvr_unified_media_free(media);
    openxcvr_unified_close(handle);
    puts("advertised max power parity: CMIS 4.0 17 W; SFF-8636 2.12 no report");
}

/* The checked-in captures don't supply all reach members. Exercise the same
 * typed serializer against independent Rev 12.4 §§6.1–6.6 literals. */
static void check_sfp_reaches(void) {
    const struct { uint8_t cable; const char *reach; } cases[] = {
        {0, "{\"om1\":90,\"om2\":130,\"om3\":1340,\"om4\":440,\"smf\":26000}"},
        {4, "{\"cable_additional\":60,\"cable_supported\":44,\"om1\":90,\"om2\":130}"},
        {8, "{\"cable_actual\":44,\"cable_additional\":60,\"om1\":90,\"om2\":130}"},
    };
    const uint8_t lengths[] = {26, 255, 13, 9, 44, 0x86};
    for (size_t i = 0; i < sizeof(cases) / sizeof(*cases); ++i) {
        uint8_t a0[128] = {3, 4};
        openxcvr_unified_xcvr *handle = NULL;
        openxcvr_unified_media *media = NULL;
        struct sbuf out = {0};
        a0[2] = cases[i].cable ? 0x21 : 7;
        a0[6] = cases[i].cable ? 0 : 1;
        a0[8] = cases[i].cable;
        a0[94] = 9;
        memcpy(a0 + 14, lengths, sizeof(lengths));
        for (size_t j = 0; j < 63; ++j) { a0[63] += a0[j]; }
        a0[95] = a0[94];
        assert(openxcvr_unified_open_bytes(a0, sizeof(a0), NULL, &handle, NULL) == 0);
        assert(openxcvr_unified_read_media(handle, &media, NULL) == 0);
        assert(media->size == sizeof(*media) && media->version == OPENXCVR_UNIFIED_MEDIA_VERSION);
        assert(media->standard.reported_revision == 9 && media->standard.decoded_major == 12 && media->standard.decoded_minor == 4);
        assert(media->has_reach);
        serialize_reach(&out, &media->reach);
        assert(out.len == strlen(cases[i].reach) && memcmp(out.data, cases[i].reach, out.len) == 0);
        free(out.data);
        openxcvr_unified_media_free(media);
        openxcvr_unified_close(handle);
    }
    puts("SFF-8472 12.4 synthetic typed reach parity: optical, supported copper, actual copper");
}

static void check_cmis_om5_reach(void) {
    /* CMIS 5.3 Table 8-44: paged MMF, with distinct OM5 and OM4 values. */
    const uint8_t image[384] = {
        [0] = 0x18, [1] = 0x53, [85] = 1, /* Lower: paged QSFP-DD, MMF */
        [203] = 7, [222] = 7, /* Page 00h: LC, checksum */
        [256 + 5] = 13, [256 + 6] = 11, [383] = 24, /* Page 01h: bytes 133, 134, 255 */
    };
    const char expected[] = "{\"om4\":22,\"om5\":26}";
    openxcvr_unified_xcvr *handle = NULL;
    openxcvr_unified_media *media = NULL;
    struct sbuf out = {0};
    assert(openxcvr_unified_open_bytes(image, sizeof(image), NULL, &handle, NULL) == 0);
    assert(openxcvr_unified_read_media(handle, &media, NULL) == 0);
    assert(media->standard.reported_revision == 0x53);
    assert(media->has_reach && media->reach.has_om5 && media->reach.om5 == 26.0);
    serialize_reach(&out, &media->reach);
    assert(out.len == sizeof(expected) - 1 && memcmp(out.data, expected, out.len) == 0);
    free(out.data);
    openxcvr_unified_media_free(media);
    openxcvr_unified_close(handle);
    puts("CMIS 5.3 synthetic typed reach parity: OM4 22 m, OM5 26 m");
}

static void serialize_hex(struct sbuf *out, openxcvr_unified_bytes bytes) {
    static const char digits[] = "0123456789abcdef";
    sbuf_str(out, "\"");
    for (size_t i = 0; i < bytes.len; i++) {
        char hex[2] = {digits[bytes.data[i] >> 4], digits[bytes.data[i] & 15]};
        sbuf_add(out, hex, 2);
    }
    sbuf_str(out, "\"");
}

static void serialize_optional_text(struct sbuf *out, openxcvr_unified_text text) {
    if (text.data) sbuf_text(out, &text);
    else sbuf_str(out, "null");
}

static void serialize_field(struct sbuf *out, const openxcvr_unified_field *v) {
    assert(v->size == sizeof(*v) && v->version == OPENXCVR_UNIFIED_FIELD_VERSION);
    sbuf_str(out, "{\"lane\":");
    if (v->lane) sbuf_uint(out, v->lane); else sbuf_str(out, "null");
    sbuf_str(out, ",\"location\":{\"bank\":"); sbuf_uint(out, v->bank);
    sbuf_str(out, ",\"bit_offset\":"); sbuf_uint(out, v->bit_offset);
    sbuf_str(out, ",\"bit_width\":"); sbuf_uint(out, v->bit_width);
    sbuf_str(out, ",\"len\":"); sbuf_uint(out, v->len);
    sbuf_str(out, ",\"offset\":"); sbuf_uint(out, v->offset);
    sbuf_str(out, ",\"page\":"); sbuf_text(out, &v->page);
    sbuf_str(out, ",\"page_id\":"); sbuf_text(out, &v->page_id);
    sbuf_str(out, "},\"name\":"); sbuf_text(out, &v->name);
    sbuf_str(out, ",\"raw\":"); serialize_hex(out, v->raw);
    sbuf_str(out, ",\"standard\":"); serialize_standard(out, &v->standard);
    sbuf_str(out, ",\"unit\":"); serialize_optional_text(out, v->unit);
    sbuf_str(out, ",\"value\":{\"kind\":");
    switch (v->kind) {
    case OPENXCVR_UNIFIED_FIELD_KIND_RAW:
        sbuf_str(out, "\"raw\",\"value\":"); sbuf_uint(out, v->raw_code); break;
    case OPENXCVR_UNIFIED_FIELD_KIND_SCALED:
        sbuf_str(out, "\"scaled\",\"value\":"); sbuf_quantity(out, v->scaled); break;
    case OPENXCVR_UNIFIED_FIELD_KIND_TEXT:
        sbuf_str(out, "\"text\",\"value\":"); sbuf_text(out, &v->text); break;
    case OPENXCVR_UNIFIED_FIELD_KIND_BYTES:
        sbuf_str(out, "\"bytes\",\"value\":"); serialize_hex(out, v->bytes); break;
    default: assert(!"unknown field kind");
    }
    sbuf_str(out, "}}");
}

static void serialize_effects(struct sbuf *out, const openxcvr_unified_text *effects, size_t count) {
    sbuf_str(out, "[");
    for (size_t i = 0; i < count; i++) {
        if (i) sbuf_str(out, ",");
        sbuf_text(out, &effects[i]);
    }
    sbuf_str(out, "]");
}

static void serialize_raw_page(struct sbuf *out, const openxcvr_unified_raw_page *v) {
    assert(v->size == sizeof(*v) && v->version == OPENXCVR_UNIFIED_RAW_PAGE_VERSION);
    sbuf_str(out, "{\"bank\":"); sbuf_uint(out, v->bank);
    sbuf_str(out, ",\"bytes\":"); serialize_hex(out, v->bytes);
    sbuf_str(out, ",\"effects\":"); serialize_effects(out, v->effects, v->effect_count);
    sbuf_str(out, ",\"offset\":"); sbuf_uint(out, v->offset);
    sbuf_str(out, ",\"page\":"); sbuf_text(out, &v->page);
    sbuf_str(out, ",\"standard\":"); serialize_standard(out, &v->standard);
    sbuf_str(out, ",\"write_only\":[");
    for (size_t i = 0; i < v->write_only_count; i++) {
        if (i) sbuf_str(out, ",");
        sbuf_str(out, "{\"mask\":"); sbuf_uint(out, v->write_only[i].mask);
        sbuf_str(out, ",\"offset\":"); sbuf_uint(out, v->write_only[i].offset);
        sbuf_str(out, "}");
    }
    sbuf_str(out, "]}");
}

enum omission { ABSENT, WITHHELD, UNRESOLVED };
static void serialize_omissions(struct sbuf *out, const openxcvr_unified_omitted_page *v, size_t count, enum omission reason) {
    sbuf_str(out, "[");
    for (size_t i = 0; i < count; i++) {
        if (i) sbuf_str(out, ",");
        sbuf_str(out, "{\"bank\":"); sbuf_uint(out, v[i].bank);
        if (reason == WITHHELD) {
            sbuf_str(out, ",\"effects\":"); serialize_effects(out, v[i].effects, v[i].effect_count);
        }
        sbuf_str(out, ",\"page\":"); sbuf_text(out, &v[i].page);
        if (reason == WITHHELD) {
            sbuf_str(out, ",\"use_instead\":"); serialize_optional_text(out, v[i].use_instead);
        } else if (reason == UNRESOLVED) {
            sbuf_str(out, ",\"reason\":"); sbuf_text(out, &v[i].reason);
        }
        sbuf_str(out, "}");
    }
    sbuf_str(out, "]");
}

static void serialize_page_set(struct sbuf *out, const openxcvr_unified_page_set *v) {
    assert(v->size == sizeof(*v) && v->version == OPENXCVR_UNIFIED_PAGE_SET_VERSION);
    sbuf_str(out, "{\"absent\":"); serialize_omissions(out, v->absent, v->absent_count, ABSENT);
    sbuf_str(out, ",\"left_out\":"); serialize_omissions(out, v->left_out, v->left_out_count, WITHHELD);
    sbuf_str(out, ",\"pages\":[");
    for (size_t i = 0; i < v->pages_count; i++) {
        if (i) sbuf_str(out, ",");
        serialize_raw_page(out, &v->pages[i]);
    }
    sbuf_str(out, "],\"standard\":"); serialize_standard(out, &v->standard);
    sbuf_str(out, ",\"unresolved\":"); serialize_omissions(out, v->unresolved, v->unresolved_count, UNRESOLVED);
    sbuf_str(out, "}");
}

static void check_low_level(const char *root) {
    const struct { const char *fixture, *field, *page; } cases[] = {
        {"cmis/fboss-cmis-5-3-osfp-800g-zr-bias-reserved", "module_state_changed_flag", "lower"},
        {"sff-8636/synthetic-sff8636-rev2-12", "data_not_ready", "lower"},
        {"sff-8472/synthetic-sff8472-rev12-5", "vendor_name", "a2h"},
    };
    for (size_t i = 0; i < sizeof(cases) / sizeof(*cases); i++) {
        char path[4096];
        struct sbuf out = {0};
        openxcvr_unified_xcvr *h = NULL;
        const openxcvr_unified_options opts = {sizeof(opts), false, true};
        assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s", root, cases[i].fixture) > 0);
        assert(openxcvr_unified_open_path(path, &opts, &h, NULL) == 0);
#define CHECK_TYPED(op, ty, ...) do { \
    openxcvr_unified_##ty *v = NULL; \
    openxcvr_unified_error *error = NULL; \
    int32_t status = openxcvr_unified_read_##op(__VA_ARGS__, &v, &error); \
    assert(snprintf(path, sizeof(path), "%s/tests/golden/unified/%s." #op ".json", root, cases[i].fixture) > 0); \
    if (status == 0) { assert(v && !error); serialize_##ty(&out, v); } \
    else { assert(!v && error && error->kind == status); serialize_error(&out, error); } \
    openxcvr_unified_##ty##_free(v); \
    openxcvr_unified_error_free(error); \
    compare_golden(&out, path); \
} while (0)
        CHECK_TYPED(field, field, h, cases[i].field, 0);
        CHECK_TYPED(field_clearing, field, h, cases[i].field, 0);
        CHECK_TYPED(raw_page, raw_page, h, 0, cases[i].page);
        CHECK_TYPED(raw_page_clearing, raw_page, h, 0, cases[i].page);
        CHECK_TYPED(family, page_set, h);
        CHECK_TYPED(family_clearing, page_set, h);
#undef CHECK_TYPED
        openxcvr_unified_close(h);
    }
    puts("low-level C typed parity: 18 outcomes across CMIS, SFF-8636 and SFF-8472");
}

int main(int argc, char **argv) {
    unsigned long opened = 0, rejected = 0;
    size_t f, i;
    assert(argc == 2);
    openxcvr_unified_summary_free(NULL);
    check_public_count_member_width();
    check_low_level(argv[1]);
    check_sfp_reaches();
    check_cmis_om5_reach();
    check_advertised_max_power(argv[1]);
    for (f = 0; f < sizeof(families) / sizeof(families[0]); ++f) {
        const struct family_spec *family = &families[f];
        size_t count = 0;
        char **stems = fixture_stems(argv[1], family, &count);
        for (i = 0; i < count; ++i) {
            check_fixture(argv[1], family, stems[i], &opened, &rejected);
            free(stems[i]);
        }
        free(stems);
        printf("unified parity %s: %zu fixtures\n", family->name, count);
    }
    printf("unified parity: %lu identity results, %lu media results, %lu health outcomes, %lu summary outcomes, %lu refused opens\n", opened, opened, opened, opened, rejected);
    return 0;
}
