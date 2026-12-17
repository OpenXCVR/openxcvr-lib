/* Private internal declarations shared across the pure-C99 observation units
 * (f16.c, observe_decode.c, observe_plan.c, observation.c). Not installed as
 * a public header. */
#ifndef OPENXCVR_OBSERVATION_INTERNAL_H
#define OPENXCVR_OBSERVATION_INTERNAL_H

#include <float.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include "openxcvr/observation.h"
#include "catalog_internal.h"

/* openxcvr_cmis_f16_to_double promises the binary64 nearest
 * m * 10^(s-24) under round-to-nearest, ties-to-even. That promise holds
 * only under ordinary binary64 evaluation: fast-math transformations and
 * excess precision (FLT_EVAL_METHOD != 0, e.g. x87 80-bit evaluation)
 * can change the rounded result, so the library refuses to build in
 * those modes rather than silently break the conversion contract. */
#if defined(__FAST_MATH__)
#error "openxcvr observation requires ordinary binary64 arithmetic: __FAST_MATH__ (fast-math) can change the F16 conversion's correctly rounded binary64 result (openxcvr_cmis_f16_to_double)"
#endif
#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD != 0
#error "openxcvr observation requires ordinary binary64 arithmetic: FLT_EVAL_METHOD != 0 (excess precision) can change the F16 conversion's correctly rounded binary64 result (openxcvr_cmis_f16_to_double)"
#endif

typedef struct openxcvr_priv_monitor_names {
    const char *temperature_page, *temperature;
    const char *supply_page, *supply;
    const char *bias_page, *bias;
    const char *tx_page, *tx;
    const char *rx_page, *rx;
} openxcvr_priv_monitor_names_t;

/* Whether a CMIS revision byte names a revision in the generated CMIS catalog
 * (driven from openxcvr_cmis_catalog.supported_revs, never a hand-maintained cap). */
static inline int openxcvr_priv_cmis_revision_known(uint8_t byte) {
    return openxcvr_priv_rev_supported(
        &openxcvr_cmis_catalog, (uint8_t)(byte >> 4), (uint8_t)(byte & 0x0f));
}

/* Whether the byte names exactly the requested revision. */
static inline int openxcvr_priv_cmis_revision_admits(
    uint8_t byte, uint8_t major, uint8_t minor
) {
    return openxcvr_priv_cmis_revision_known(byte)
        && (byte >> 4) == major && (byte & 0x0f) == minor;
}

/* The row's own range at bank 0 (the decoder's monitor queries use bank 0). */
static inline openxcvr_range openxcvr_priv_row_range_bank0(
    const openxcvr_catalog_row_t *row
) {
    return (openxcvr_range){
        row->address, 0, row->page, (uint8_t)row->offset, row->len
    };
}

static inline openxcvr_range openxcvr_priv_loc_range(
    const openxcvr_field_loc_t *loc
) {
    return (openxcvr_range){
        loc->address, 0, loc->page, (uint8_t)loc->offset, loc->len
    };
}

/* A metadata location's range at one bank; the uint16 offset is
 * validated (rule 8) before this conversion to the uint8 range offset. */
static inline openxcvr_range openxcvr_priv_loc_range_bank(
    const openxcvr_field_loc_t *loc, uint8_t bank
) {
    return (openxcvr_range){
        loc->address, bank, loc->page, (uint8_t)loc->offset, loc->len
    };
}

static inline openxcvr_planned_read_t openxcvr_priv_make_planned(
    openxcvr_range range, const char *purpose
) {
    openxcvr_planned_read_t read;
    memset(&read, 0, sizeof(read));
    read.range = range;
    /* A range in an upper page (page != 0) is optional: flat-memory
     * modules implement only page 00h (CMIS memory_model, lower byte 2
     * bit 7; SFF-8636 flat_memory, byte 2 bit 2). */
    read.optional = range.page != 0;
    read.purpose = purpose;
    return read;
}

/* ─── f16.c: numeric & wire conversion helpers ───────────────────────── */

OPENXCVR_INTERNAL uint16_t openxcvr_priv_read_u16be(const uint8_t *bytes);
OPENXCVR_INTERNAL uint16_t openxcvr_priv_read_u16le(const uint8_t *bytes);
OPENXCVR_INTERNAL int32_t openxcvr_priv_read_i16be(const uint8_t *bytes);
OPENXCVR_INTERNAL uint32_t openxcvr_priv_read_u32be(const uint8_t *bytes);
OPENXCVR_INTERNAL float openxcvr_priv_read_f32be(const uint8_t *bytes);
OPENXCVR_INTERNAL double openxcvr_priv_scaled_lsb(const openxcvr_scaled_lsb_t *lsb);
OPENXCVR_INTERNAL double openxcvr_priv_sign_extend(double raw, uint16_t bits);
OPENXCVR_INTERNAL double openxcvr_priv_raw_magnitude(
    const openxcvr_resolved_field_t *entry, uint64_t raw,
    const openxcvr_scaled_lsb_t *lsb
);

/* ─── observe_decode.c: view, prerequisite & bias-scaling helpers ────── */

OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_validate_view(
    const openxcvr_range_observation *ranges, size_t count
);
OPENXCVR_INTERNAL const uint8_t *openxcvr_priv_supplied_at(
    const openxcvr_range_observation *ranges, size_t count, openxcvr_range range
);
OPENXCVR_INTERNAL int openxcvr_priv_supplied_fragmented_bytes(
    const openxcvr_range_observation *ranges, size_t count,
    openxcvr_range range, uint8_t *out, size_t cap
);
OPENXCVR_INTERNAL int openxcvr_priv_row_scaling_needs_bias_advertisement(
    const openxcvr_catalog_row_t *row
);
OPENXCVR_INTERNAL openxcvr_range openxcvr_priv_prereq_range(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_prerequisite_equals_t *prereq
);
OPENXCVR_INTERNAL int openxcvr_priv_prereq_raw(
    const openxcvr_prerequisite_equals_t *prereq,
    const uint8_t *bytes, uint64_t *raw
);

/* ─── observation.c: compliance, gate, validation & coalescing helpers ─ */

OPENXCVR_INTERNAL const char *openxcvr_priv_compliance_meaning(
    openxcvr_spec_kind_t family, uint8_t code
);
OPENXCVR_INTERNAL int openxcvr_priv_compliance_admits(
    openxcvr_spec_kind_t family, uint8_t code, uint8_t major, uint8_t minor
);
OPENXCVR_INTERNAL int openxcvr_priv_compliance_field(
    openxcvr_spec_kind_t family, const char **page, const char **name
);
OPENXCVR_INTERNAL const openxcvr_priv_monitor_names_t *openxcvr_priv_monitors_for(
    openxcvr_spec_kind_t family
);
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_plan_table(
    openxcvr_spec_kind_t family, uint8_t major, uint8_t minor,
    const openxcvr_family_catalog_t **table,
    const openxcvr_priv_monitor_names_t **monitors
);
OPENXCVR_INTERNAL const openxcvr_catalog_row_t *openxcvr_priv_plan_family_gate(
    openxcvr_spec_kind_t family, const openxcvr_family_catalog_t *table,
    uint8_t major, uint8_t minor
);
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_verify_cmis_revision(
    uint8_t major, uint8_t minor,
    const openxcvr_range_observation *ranges, size_t count
);
OPENXCVR_INTERNAL int openxcvr_priv_plan_row_range_valid(
    const openxcvr_catalog_row_t *row
);
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_validate_field_entries(
    const openxcvr_resolved_field_t *entries, size_t entry_count,
    openxcvr_spec_kind_t family, uint8_t revision_major, uint8_t revision_minor
);
OPENXCVR_INTERNAL int openxcvr_priv_field_restrictive_effect(
    const openxcvr_family_catalog_t *table, uint8_t major, uint8_t minor,
    openxcvr_range range, openxcvr_field_plan_refusal_reason_t *reason
);
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_coalesce_planned_reads(
    openxcvr_planned_read_t *reads, size_t *count
);

#endif
