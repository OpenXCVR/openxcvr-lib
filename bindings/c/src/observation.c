/* Top-level basic observation orchestrator and shared family/catalog/planning
 * helpers. Mirrors openxcvr::observation. */
#include "observation_internal.h"

#include <string.h>

/* ─── SFF revision-compliance lookup tables ──────────────────────────── */

/* The reported revision is independent of when the code was introduced.
 * Only an explicit reported revision matching the schema revision admits a
 * decode. Named codes without one still have a display meaning. */
typedef struct {
    const char *meaning;
    int has_reports;
    uint8_t reports_major;
    uint8_t reports_minor;
} compliance_code_t;

#include "catalog/sff8636_compliance.inc"
#include "catalog/sff8472_compliance.inc"

static const compliance_code_t *compliance_entry(openxcvr_spec_kind_t family, uint8_t code) {
    switch (family) {
    case OPENXCVR_SPEC_SFF8636:
        return &SFF8636_COMPLIANCE[code];
    case OPENXCVR_SPEC_SFF8472:
        return &SFF8472_COMPLIANCE[code];
    default:
        return NULL;
    }
}

OPENXCVR_INTERNAL const char *openxcvr_priv_compliance_meaning(
    openxcvr_spec_kind_t family, uint8_t code
) {
    const compliance_code_t *entry = compliance_entry(family, code);
    return entry != NULL && entry->meaning != NULL ? entry->meaning : "Reserved";
}

OPENXCVR_INTERNAL int openxcvr_priv_compliance_admits(
    openxcvr_spec_kind_t family, uint8_t code, uint8_t major, uint8_t minor
) {
    const compliance_code_t *entry = compliance_entry(family, code);
    return entry != NULL && entry->has_reports
        && entry->reports_major == major && entry->reports_minor == minor;
}

/* Where each SFF family's compliance byte lives (page id, field name); the
 * catalog supplies the location. */
OPENXCVR_INTERNAL int openxcvr_priv_compliance_field(
    openxcvr_spec_kind_t family, const char **page, const char **name
) {
    switch (family) {
    case OPENXCVR_SPEC_SFF8636:
        *page = "Sff8636LowerMemory";
        *name = "revision_compliance";
        return 1;
    case OPENXCVR_SPEC_SFF8472:
        *page = "page_a0h_base_memory";
        *name = "sff8472_compliance";
        return 1;
    default:
        return 0;
    }
}

/* ─── family monitor tables & revision/gate helpers ──────────────────── */

static const openxcvr_priv_monitor_names_t CMIS_MONITORS = {
    "CmisLowerMemory", "temp_mon_value",
    "CmisLowerMemory", "vcc_mon_voltage",
    "CmisPage11hLaneStatus", "laser_bias_tx",
    "CmisPage11hLaneStatus", "optical_power_tx",
    "CmisPage11hLaneStatus", "optical_power_rx",
};

static const openxcvr_priv_monitor_names_t SFF8636_MONITORS = {
    "Sff8636LowerMemory", "temperature",
    "Sff8636LowerMemory", "supply_voltage",
    "Sff8636LowerMemory", "tx_bias_lane",
    "Sff8636LowerMemory", "tx_power_lane",
    "Sff8636LowerMemory", "rx_power_lane",
};

static const openxcvr_priv_monitor_names_t SFF8472_MONITORS = {
    "page_a2h_diagnostics_base", "temperature",
    "page_a2h_diagnostics_base", "supply_voltage",
    "page_a2h_diagnostics_base", "tx_bias",
    "page_a2h_diagnostics_base", "tx_power",
    "page_a2h_diagnostics_base", "rx_power",
};

OPENXCVR_INTERNAL const openxcvr_priv_monitor_names_t *openxcvr_priv_monitors_for(
    openxcvr_spec_kind_t family
) {
    switch (family) {
    case OPENXCVR_SPEC_CMIS:
        return &CMIS_MONITORS;
    case OPENXCVR_SPEC_SFF8636:
        return &SFF8636_MONITORS;
    case OPENXCVR_SPEC_SFF8472:
        return &SFF8472_MONITORS;
    default:
        return NULL;
    }
}

/* Family/revision gate shared by the plan entry points. */
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_plan_table(
    openxcvr_spec_kind_t family, uint8_t major, uint8_t minor,
    const openxcvr_family_catalog_t **table,
    const openxcvr_priv_monitor_names_t **monitors
) {
    const openxcvr_family_catalog_t *t = openxcvr_catalog_table(family);
    const openxcvr_priv_monitor_names_t *m = openxcvr_priv_monitors_for(family);
    *table = t;
    if (monitors != NULL) {
        *monitors = m;
    }
    if (t == NULL || m == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    if (!openxcvr_priv_rev_supported(t, major, minor)) {
        return OPENXCVR_ERR_UNSUPPORTED_REVISION;
    }
    return OPENXCVR_OK;
}

/* The family gate row read by the planners: the CMIS lower-memory revision
 * row, or the SFF compliance row — the same rows the basic plan and the
 * decoders resolve, never a second offset table. NULL is a catalog defect
 * (the callers fail closed). */
OPENXCVR_INTERNAL const openxcvr_catalog_row_t *openxcvr_priv_plan_family_gate(
    openxcvr_spec_kind_t family, const openxcvr_family_catalog_t *table,
    uint8_t major, uint8_t minor
) {
    switch (family) {
    case OPENXCVR_SPEC_CMIS:
        return openxcvr_priv_find_row(
            table, "CmisLowerMemory", "cmis_revision", major, minor
        );
    case OPENXCVR_SPEC_SFF8636:
    case OPENXCVR_SPEC_SFF8472: {
        const char *page = NULL;
        const char *name = NULL;
        if (!openxcvr_priv_compliance_field(family, &page, &name)) {
            return NULL;
        }
        return openxcvr_priv_find_row(table, page, name, major, minor);
    }
    default:
        return NULL;
    }
}

/* CMIS: prove the requested revision against the snapshot's byte 1. */
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_verify_cmis_revision(
    uint8_t major, uint8_t minor,
    const openxcvr_range_observation *ranges, size_t count
) {
    const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
        &openxcvr_cmis_catalog, "CmisLowerMemory", "cmis_revision", major, minor
    );
    if (row == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    const uint8_t *bytes = openxcvr_priv_supplied_at(
        ranges, count, openxcvr_priv_row_range_bank0(row)
    );
    if (bytes == NULL) {
        return OPENXCVR_ERR_INSUFFICIENT_INPUT;
    }
    const uint8_t detected_major = bytes[0] >> 4;
    const uint8_t detected_minor = bytes[0] & 0x0f;
    if (!openxcvr_priv_cmis_revision_known(bytes[0])) {
        return OPENXCVR_ERR_UNSUPPORTED_REVISION;
    }
    if (detected_major != major || detected_minor != minor) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    return OPENXCVR_OK;
}

/* ─── basic observation set ──────────────────────────────────────────── */

/* Resolve one monitor (optionally one lane) through the public resolver so
 * the catalog stays the single location source. */
static openxcvr_status resolve_monitor(
    openxcvr_spec_kind_t family, const openxcvr_family_catalog_t *table, const char *page,
    const char *name, uint8_t major, uint8_t minor, openxcvr_lane_selection_t lane,
    uint16_t lane_arg, openxcvr_resolved_field_t *out
) {
    const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(table, page, name, major, minor);
    if (row == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    const openxcvr_field_query_t query = {name, lane, lane_arg, page, 0};
    size_t count = 0;
    const openxcvr_status status =
        openxcvr_catalog_resolve(family, major, minor, &query, out, 1, &count);
    if (status != OPENXCVR_OK || count != 1) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    return OPENXCVR_OK;
}

openxcvr_status openxcvr_observe_basic(
    openxcvr_spec_kind_t family,
    uint8_t revision_major, uint8_t revision_minor,
    const openxcvr_range_observation *ranges, size_t count,
    const openxcvr_observe_options_t *options,
    openxcvr_basic_observations_t *out
) {
    if (ranges == NULL || out == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    const openxcvr_family_catalog_t *table = openxcvr_catalog_table(family);
    const openxcvr_priv_monitor_names_t *monitors = openxcvr_priv_monitors_for(family);
    if (table == NULL || monitors == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    openxcvr_status status = openxcvr_priv_validate_view(ranges, count);
    if (status != OPENXCVR_OK) {
        return status;
    }
    if (!openxcvr_priv_rev_supported(table, revision_major, revision_minor)) {
        return OPENXCVR_ERR_UNSUPPORTED_REVISION;
    }
    if (family == OPENXCVR_SPEC_CMIS) {
        status = openxcvr_priv_verify_cmis_revision(
            revision_major, revision_minor, ranges, count
        );
        if (status != OPENXCVR_OK) {
            return status;
        }
    }

    openxcvr_resolved_field_t temperature_entry, supply_entry, bias_entry, tx_entry, rx_entry;
    status = resolve_monitor(family, table, monitors->temperature_page, monitors->temperature,
        revision_major, revision_minor, OPENXCVR_LANE_UNSPECIFIED, 0, &temperature_entry);
    if (status != OPENXCVR_OK) {
        return status;
    }
    status = resolve_monitor(family, table, monitors->supply_page, monitors->supply,
        revision_major, revision_minor, OPENXCVR_LANE_UNSPECIFIED, 0, &supply_entry);
    if (status != OPENXCVR_OK) {
        return status;
    }
    status = resolve_monitor(family, table, monitors->bias_page, monitors->bias,
        revision_major, revision_minor, OPENXCVR_LANE_UNSPECIFIED, 0, &bias_entry);
    if (status != OPENXCVR_OK) {
        return status;
    }
    status = resolve_monitor(family, table, monitors->tx_page, monitors->tx,
        revision_major, revision_minor, OPENXCVR_LANE_UNSPECIFIED, 0, &tx_entry);
    if (status != OPENXCVR_OK) {
        return status;
    }
    status = resolve_monitor(family, table, monitors->rx_page, monitors->rx,
        revision_major, revision_minor, OPENXCVR_LANE_UNSPECIFIED, 0, &rx_entry);
    if (status != OPENXCVR_OK) {
        return status;
    }

    memset(out, 0, sizeof(*out));
    out->revision_major = revision_major;
    out->revision_minor = revision_minor;

    /* What the module reports, for the result: SFF-8636 page 00h byte 1 /
     * SFF-8472 A0h byte 94 (CMIS has no compliance code). The per-field
     * gate inside openxcvr_observe_field decides the decode outcomes. */
    {
        const char *page = NULL;
        const char *name = NULL;
        if (openxcvr_priv_compliance_field(family, &page, &name)) {
            const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
                table, page, name, revision_major, revision_minor
            );
            if (row != NULL) {
                const uint8_t *bytes = openxcvr_priv_supplied_at(
                    ranges, count, openxcvr_priv_row_range_bank0(row)
                );
                if (bytes != NULL) {
                    out->has_reported_compliance = 1;
                    out->reported_compliance_code = bytes[0];
                    out->reported_compliance_meaning =
                        openxcvr_priv_compliance_meaning(family, bytes[0]);
                }
            }
        }
    }

    status = openxcvr_observe_field(&temperature_entry, ranges, count, options, &out->temperature);
    if (status != OPENXCVR_OK) {
        return status;
    }
    status = openxcvr_observe_field(&supply_entry, ranges, count, options, &out->supply_voltage);
    if (status != OPENXCVR_OK) {
        return status;
    }

    const openxcvr_catalog_row_t *bias_row = bias_entry.row;
    uint16_t lane_first = 1, lane_last = 1;
    int per_lane = 0;
    if (bias_row->has_instances) {
        per_lane = 1;
        lane_first = bias_row->instances.first;
        lane_last = bias_row->instances.last;
    }
    for (uint32_t lane = lane_first; lane <= lane_last; ++lane) {
        if (per_lane && !openxcvr_catalog_has_instance(family, bias_row, (uint16_t)lane)) {
            continue;
        }
        if (out->lane_count >= OPENXCVR_OBSERVATION_MAX_LANES) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        openxcvr_resolved_field_t lane_bias, lane_tx, lane_rx;
        const openxcvr_lane_selection_t selection =
            per_lane ? OPENXCVR_LANE_ONE : OPENXCVR_LANE_UNSPECIFIED;
        status = resolve_monitor(family, table, monitors->bias_page, monitors->bias,
            revision_major, revision_minor, selection, (uint16_t)lane, &lane_bias);
        if (status != OPENXCVR_OK) {
            return status;
        }
        status = resolve_monitor(family, table, monitors->tx_page, monitors->tx,
            revision_major, revision_minor, selection, (uint16_t)lane, &lane_tx);
        if (status != OPENXCVR_OK) {
            return status;
        }
        status = resolve_monitor(family, table, monitors->rx_page, monitors->rx,
            revision_major, revision_minor, selection, (uint16_t)lane, &lane_rx);
        if (status != OPENXCVR_OK) {
            return status;
        }
        openxcvr_lane_observations_t *slot = &out->lanes[out->lane_count++];
        slot->lane = (uint16_t)(per_lane ? lane : 1);
        status = openxcvr_observe_field(&lane_bias, ranges, count, options, &slot->tx_bias);
        if (status != OPENXCVR_OK) {
            return status;
        }
        status = openxcvr_observe_field(&lane_tx, ranges, count, options, &slot->tx_power);
        if (status != OPENXCVR_OK) {
            return status;
        }
        status = openxcvr_observe_field(&lane_rx, ranges, count, options, &slot->rx_power);
        if (status != OPENXCVR_OK) {
            return status;
        }
    }
    return OPENXCVR_OK;
}

/* ─── shared entry validation, read-effect & coalescing helpers ──────── */

/* Rule 8 helpers: a metadata span is valid exactly when its uint16_t
 * offset and length are in-window — validated BEFORE any conversion to
 * the uint8_t range offset — and a location is valid when its address
 * is within the seven-bit I2C bound (openxcvr.h:32, the same bound
 * range_valid enforces on views and Rust Range::validate enforces on
 * every planned range) and its span is. */
static int plan_meta_range_valid(uint16_t offset, uint16_t len) {
    return len != 0 && (uint32_t)offset + (uint32_t)len <= 256;
}

static int plan_loc_valid(const openxcvr_field_loc_t *loc) {
    return loc->address <= 0x7f && plan_meta_range_valid(loc->offset, loc->len);
}

/* C-B1/C-A4: a catalog row's own planned range (the family gate, the
 * bias advertisement) must satisfy the same two bounds before it is
 * planned or read, so a defective generated row fails closed with
 * INVALID_ARGUMENT instead of truncating into an out-of-contract
 * range — matching Rust gate_range.validate() and
 * advertisement_range.validate(). */
OPENXCVR_INTERNAL int openxcvr_priv_plan_row_range_valid(
    const openxcvr_catalog_row_t *row
) {
    return row->address <= 0x7f && plan_meta_range_valid(row->offset, row->len);
}

/* A value inside a generated enum's declared tag range (a plain signed
 * comparison would admit negative casts). */
static int plan_field_kind_known(openxcvr_field_kind_t kind) {
    return (unsigned)kind <= (unsigned)OPENXCVR_FIELD_ENUM_REF;
}

static int plan_presence_kind_known(openxcvr_presence_kind_t kind) {
    return (unsigned)kind <= (unsigned)OPENXCVR_PRESENCE_UNSUPPORTED;
}

static int plan_scaling_kind_known(openxcvr_scaling_kind_t kind) {
    return (unsigned)kind <= (unsigned)OPENXCVR_SCALING_F16;
}

/* Whether a prerequisite kind's extraction shifts within one byte
 * (rule 8: the shift bound is validated before the shift happens). */
static int prereq_shifts_within_byte(openxcvr_field_kind_t kind) {
    switch (kind) {
    case OPENXCVR_FIELD_BOOL:
    case OPENXCVR_FIELD_U2:
    case OPENXCVR_FIELD_U3:
    case OPENXCVR_FIELD_U4:
    case OPENXCVR_FIELD_U5:
    case OPENXCVR_FIELD_U6:
    case OPENXCVR_FIELD_U7:
    case OPENXCVR_FIELD_U8:
    case OPENXCVR_FIELD_I8:
    case OPENXCVR_FIELD_ENUM_REF:
        return 1;
    default:
        return 0;
    }
}

/* Rule 8 structural validation of one entry against its row metadata:
 * known enum tags (field kind, presence kind, prerequisite field kind,
 * scaling kind), required metadata strings the plan's outputs borrow
 * (the row name, the prerequisite field, the unsupported expression, the
 * discriminator field), the row's own seven-bit address, in-window
 * footprint and applicability at the requested revision, an entry range
 * consistent with the row (address, page, length, bank policy and the
 * selected instance), the seven-bit address and in-window span of every
 * prerequisite, discriminator, content-switch and declared external
 * constant location (ruling 2: a LINEAR row always
 * carries slope and offset locations, a POLYNOMIAL row five
 * coefficients), and extraction shift bounds. Structurally valid
 * hand-built rows need no generated-table membership; a known
 * non-scalar prerequisite kind is NOT malformed and refuses at
 * admission instead (ruling 3). */
static int plan_row_valid(const openxcvr_resolved_field_t *entry) {
    const openxcvr_catalog_row_t *row = entry->row;

    if (row->name == NULL
        || !plan_field_kind_known(row->kind)
        || !plan_presence_kind_known(row->presence_kind)
        || !plan_scaling_kind_known(row->scaling.kind)) {
        return 0;
    }
    if (!openxcvr_priv_row_applicable(row, entry->revision_major, entry->revision_minor)) {
        return 0;
    }
    if (row->address > 0x7f || !plan_meta_range_valid(row->offset, row->len)) {
        return 0;
    }

    /* The resolved range must agree with the row's own footprint:
     * address, page, length, bank policy and the selected instance
     * (rule 8's invalid ranges and selected-instance geometry). */
    if (entry->range.address != row->address || entry->range.page != row->page
        || entry->range.len != row->len
        || (!row->banked && entry->range.bank != 0)
        || (uint32_t)entry->range.offset + entry->range.len > 256) {
        return 0;
    }
    if (row->has_instances) {
        const openxcvr_instance_dimension_t *dim = &row->instances;
        if (dim->count == 0 || dim->offsets == NULL || dim->bit_offsets == NULL) {
            return 0;
        }
        if (entry->has_lane) {
            if (!openxcvr_catalog_has_instance(entry->family, row, entry->lane)) {
                return 0;
            }
            const size_t slot = (size_t)(entry->lane - dim->first);
            if (slot >= dim->count
                || (uint32_t)entry->range.offset
                    != (uint32_t)dim->offsets[slot]) {
                return 0;
            }
        } else if ((uint32_t)entry->range.offset != (uint32_t)dim->offsets[0]) {
            return 0;
        }
    } else if ((uint32_t)entry->range.offset != (uint32_t)row->offset) {
        return 0;
    }

    switch (row->presence_kind) {
    case OPENXCVR_PRESENCE_EQUALS: {
        const openxcvr_prerequisite_equals_t *prereq = &row->presence_equals;
        if (prereq->field == NULL || !plan_field_kind_known(prereq->kind)
            || !plan_loc_valid(&prereq->loc)) {
            return 0;
        }
        if (prereq_shifts_within_byte(prereq->kind) && prereq->bit_offset > 7) {
            return 0;
        }
        if (prereq->has_content_switch
            && !plan_loc_valid(&prereq->content_switch.data)) {
            return 0;
        }
        break;
    }
    case OPENXCVR_PRESENCE_UNSUPPORTED:
        if (row->presence_expr == NULL) {
            return 0;
        }
        break;
    default:
        break;
    }

    if (row->has_discriminator
        && (row->discriminator.field == NULL
            || !plan_loc_valid(&row->discriminator.loc))) {
        return 0;
    }
    switch (row->scaling.kind) {
    case OPENXCVR_SCALING_LINEAR:
        if (!plan_loc_valid(&row->scaling.linear.slope)
            || !plan_loc_valid(&row->scaling.linear.offset)) {
            return 0;
        }
        break;
    case OPENXCVR_SCALING_POLYNOMIAL:
        for (size_t i = 0; i < 5; ++i) {
            if (!plan_loc_valid(&row->scaling.poly.coefficients[i])) {
                return 0;
            }
        }
        break;
    default:
        break;
    }
    return 1;
}

/* Stage 1b shared entry validation, mirroring Rust validate_field_entries
 * where the C contract settles it: entries non-NULL exactly when the count
 * is positive, every row present, every entry resolved at exactly the
 * requested family and revision, and every entry structurally valid
 * against its row metadata (rule 8: unknown enum tags, required NULL
 * metadata strings, invalid ranges and geometry, inconsistent
 * address/page/length/bank policy and rows inapplicable at the requested
 * revision are plan-level INVALID_ARGUMENT; a known non-scalar
 * prerequisite kind stays structurally valid and refuses at admission
 * instead — ruling 3). Family/revision admission (the catalog table
 * lookup) stays with openxcvr_priv_plan_table, as in Rust; the entry-count
 * bound is checked by both entry points before this traversal (ruling 4). */
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_validate_field_entries(
    const openxcvr_resolved_field_t *entries, size_t entry_count,
    openxcvr_spec_kind_t family, uint8_t revision_major, uint8_t revision_minor
) {
    if (entries == NULL) {
        return entry_count == 0 ? OPENXCVR_OK : OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    for (size_t i = 0; i < entry_count; ++i) {
        const openxcvr_resolved_field_t *entry = &entries[i];
        if (entry->row == NULL || entry->family != family
            || entry->revision_major != revision_major
            || entry->revision_minor != revision_minor
            || !plan_row_valid(entry)) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
    }
    return OPENXCVR_OK;
}

/* P-B3: an applicable row's effect footprint is the union of its own
 * span and every standardized instance offset span (each instance occupies
 * row-len bytes at its own offset) — per-lane flags carry their read
 * effect at every lane's byte, not only at the row's declared offset,
 * so a range outside the row span but inside an instance span is
 * still effect-checked. */
static int row_effect_overlaps(openxcvr_spec_kind_t family,
    const openxcvr_catalog_row_t *row, openxcvr_range range) {
    if ((uint32_t)row->offset < (uint32_t)range.offset + range.len
        && (uint32_t)range.offset < (uint32_t)row->offset + row->len) {
        return 1;
    }
    if (row->has_instances && row->instances.offsets != NULL) {
        for (size_t i = 0; i < row->instances.count; ++i) {
            if (!openxcvr_catalog_has_instance(family, row, (uint16_t)(row->instances.first + i))) {
                continue;
            }
            const uint16_t off = row->instances.offsets[i];
            if ((uint32_t)off < (uint32_t)range.offset + range.len
                && (uint32_t)range.offset < (uint32_t)off + row->len) {
                return 1;
            }
        }
    }
    return 0;
}

/* The restrictive read effect any applicable catalog row overlapping the
 * range carries, as Rust restrictive_effect classifies it: rows are matched
 * by (address, page) and byte overlap against the row's effect footprint
 * (own span union instance spans, P-B3), deliberately not by bank (a banked
 * page's effect rows apply to the same offsets on every bank, so the check
 * is conservative, never permissive), and the first matching row in table
 * order wins with per-row precedence write-only before clear-on-read
 * before acknowledge-on-read. Sets *reason and returns 1 when restrictive. */
OPENXCVR_INTERNAL int openxcvr_priv_field_restrictive_effect(
    const openxcvr_family_catalog_t *table, uint8_t major, uint8_t minor,
    openxcvr_range range, openxcvr_field_plan_refusal_reason_t *reason
) {
    for (size_t i = 0; i < table->row_count; ++i) {
        const openxcvr_catalog_row_t *row = &table->rows[i];
        if (!openxcvr_priv_row_applicable(row, major, minor)) {
            continue;
        }
        if (row->address != range.address || row->page != range.page) {
            continue;
        }
        if (!row_effect_overlaps((openxcvr_spec_kind_t)table->family, row, range)) {
            continue;
        }
        if ((row->read_effect_mask & OPENXCVR_READ_EFFECT_WRITE_ONLY) != 0) {
            *reason = OPENXCVR_FIELD_PLAN_WRITE_ONLY;
            return 1;
        }
        if ((row->read_effect_mask & OPENXCVR_READ_EFFECT_CLEAR_ON_READ) != 0) {
            *reason = OPENXCVR_FIELD_PLAN_CLEAR_ON_READ;
            return 1;
        }
        if ((row->read_effect_mask & OPENXCVR_READ_EFFECT_ACK_STARTUP) != 0) {
            *reason = OPENXCVR_FIELD_PLAN_ACKNOWLEDGE_ON_READ;
            return 1;
        }
    }
    return 0;
}

/* Whether *a sorts strictly before *b by unsigned (address, page, bank,
 * offset, len) — the coalescing sort key; equal keys compare 0 so a stable
 * sort preserves contributor insertion order. */
static int plan_read_before(
    const openxcvr_planned_read_t *a, const openxcvr_planned_read_t *b
) {
    if (a->range.address != b->range.address) {
        return a->range.address < b->range.address;
    }
    if (a->range.page != b->range.page) {
        return a->range.page < b->range.page;
    }
    if (a->range.bank != b->range.bank) {
        return a->range.bank < b->range.bank;
    }
    if (a->range.offset != b->range.offset) {
        return a->range.offset < b->range.offset;
    }
    return a->range.len < b->range.len;
}

/* Coalesce planned reads in place, exactly as Rust coalesce_reads: a
 * stable sort by (address, page, bank, offset, len), then a merge of
 * touching or overlapping ranges within one address/bank/page selection
 * (never across a gap), each merged read keeping its first contributor's
 * purpose. The output bound applies only after complete coalescing:
 * more than OPENXCVR_FIELD_PLAN_MAX_RANGES final reads is OUT_OF_RANGE,
 * not SHORT_BUFFER. On success *count is the final read count. */
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_coalesce_planned_reads(
    openxcvr_planned_read_t *reads, size_t *count
) {
    for (size_t i = 1; i < *count; ++i) {
        const openxcvr_planned_read_t key = reads[i];
        size_t j = i;
        while (j > 0 && plan_read_before(&key, &reads[j - 1])) {
            reads[j] = reads[j - 1];
            --j;
        }
        reads[j] = key;
    }
    size_t out = 0;
    for (size_t i = 0; i < *count; ++i) {
        const openxcvr_range range = reads[i].range;
        if (out > 0) {
            openxcvr_planned_read_t *last = &reads[out - 1];
            if (last->range.address == range.address && last->range.bank == range.bank
                && last->range.page == range.page
                && (uint32_t)range.offset
                    <= (uint32_t)last->range.offset + last->range.len) {
                const uint32_t last_end =
                    (uint32_t)last->range.offset + last->range.len;
                const uint32_t end = (uint32_t)range.offset + range.len;
                const uint32_t merged_end = last_end > end ? last_end : end;
                last->range.len =
                    (uint16_t)(merged_end - (uint32_t)last->range.offset);
                continue;
            }
        }
        reads[out++] = reads[i];
    }
    *count = out;
    if (out > OPENXCVR_FIELD_PLAN_MAX_RANGES) {
        return OPENXCVR_ERR_OUT_OF_RANGE;
    }
    return OPENXCVR_OK;
}
