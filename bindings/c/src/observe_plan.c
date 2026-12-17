/* Basic and arbitrary-field two-round read planners. Mirrors
 * openxcvr::observation::{basic_read_prelude, basic_read_remaining} and
 * Stage 1b field read planning. */
#include "observation_internal.h"

#include <string.h>

/* ─── Basic observation read plan ──────────────────────────────────────
 *
 * Mirrors openxcvr::observation::{basic_read_prelude, basic_read_remaining}:
 * which exact bytes a caller must acquire so openxcvr_observe_basic decodes
 * everything a full snapshot would. Every location comes from the same
 * catalog rows the decoder resolves (openxcvr_priv_find_row over the
 * generated tables); there is no second offset table. Two stages, because
 * what the decode reads depends on bytes only known after reading: a fixed
 * per-family prelude (revision/compliance gate byte, plus the SFF-8472
 * calibration discriminator byte), then the remaining ranges given those
 * bytes. */

/* 5 monitors + at most 5 constants per monitor + the CMIS advertisement. */
#define PLAN_MAX_READS 32

static int plan_push(
    openxcvr_planned_read_t *reads, size_t *count,
    openxcvr_range range, const char *purpose
) {
    if (*count >= PLAN_MAX_READS) {
        /* A generated-table shape beyond the planned bound: refuse rather
         * than write past it. */
        return 0;
    }
    reads[(*count)++] = openxcvr_priv_make_planned(range, purpose);
    return 1;
}

/* The enclosing span of the row's instance dimension: the exact bytes
 * every instance occupies (a plain field is its own span). */
static openxcvr_range row_span(const openxcvr_catalog_row_t *row) {
    openxcvr_range range = openxcvr_priv_row_range_bank0(row);
    if (row->has_instances && row->instances.count > 0) {
        const uint16_t first = row->instances.offsets[0];
        const uint16_t last =
            (uint16_t)(row->instances.offsets[row->instances.count - 1] + row->len);
        range.offset = (uint8_t)first;
        range.len = (uint16_t)(last - first);
    }
    return range;
}

static int same_range(openxcvr_range a, openxcvr_range b) {
    return a.address == b.address && a.bank == b.bank && a.page == b.page
        && a.offset == b.offset && a.len == b.len;
}

openxcvr_status openxcvr_basic_read_prelude(
    openxcvr_spec_kind_t family,
    uint8_t revision_major, uint8_t revision_minor,
    openxcvr_planned_read_t *out, size_t capacity, size_t *count
) {
    if (count == NULL || (out == NULL && capacity != 0)) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    const openxcvr_family_catalog_t *table = NULL;
    const openxcvr_basic_monitor_set_t *monitors = NULL;
    openxcvr_status status = openxcvr_priv_plan_table(
        family, revision_major, revision_minor, &table, &monitors
    );
    if (status != OPENXCVR_OK) {
        return status;
    }
    openxcvr_planned_read_t reads[PLAN_MAX_READS];
    size_t n = 0;
    /* The revision/compliance gate row. */
    const openxcvr_catalog_row_t *gate =
        openxcvr_priv_plan_family_gate(family, table, revision_major, revision_minor);
    if (gate == NULL
        || !plan_push(reads, &n, openxcvr_priv_row_range_bank0(gate), gate->name)) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    /* The monitor rows' external-calibration discriminators, unique, in
     * monitor order (SFF-8472's five rows share one location). */
    const struct {
        const char *page;
        const char *name;
    } five[5] = {
        {monitors->temperature.page_id, monitors->temperature.field_name},
        {monitors->supply.page_id, monitors->supply.field_name},
        {monitors->bias.page_id, monitors->bias.field_name},
        {monitors->tx_power.page_id, monitors->tx_power.field_name},
        {monitors->rx_power.page_id, monitors->rx_power.field_name},
    };
    for (size_t i = 0; i < 5; ++i) {
        const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
            table, five[i].page, five[i].name, revision_major, revision_minor
        );
        if (row == NULL || !row->has_discriminator) {
            continue;
        }
        const openxcvr_range range = openxcvr_priv_loc_range(&row->discriminator.loc);
        int seen = 0;
        for (size_t j = 0; j < n; ++j) {
            if (same_range(reads[j].range, range)) {
                seen = 1;
                break;
            }
        }
        if (!seen && !plan_push(reads, &n, range, row->discriminator.field)) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
    }
    *count = n;
    if (out == NULL) {
        return OPENXCVR_OK;
    }
    if (capacity < n) {
        return OPENXCVR_ERR_SHORT_BUFFER;
    }
    memcpy(out, reads, n * sizeof(reads[0]));
    return OPENXCVR_OK;
}

openxcvr_status openxcvr_basic_read_remaining(
    openxcvr_spec_kind_t family,
    uint8_t revision_major, uint8_t revision_minor,
    const openxcvr_range_observation *ranges, size_t count,
    openxcvr_planned_read_t *out, size_t capacity, size_t *out_count
) {
    if (ranges == NULL || out_count == NULL || (out == NULL && capacity != 0)) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    const openxcvr_family_catalog_t *table = NULL;
    const openxcvr_basic_monitor_set_t *monitors = NULL;
    openxcvr_status status = openxcvr_priv_plan_table(
        family, revision_major, revision_minor, &table, &monitors
    );
    if (status != OPENXCVR_OK) {
        return status;
    }
    status = openxcvr_priv_validate_view(ranges, count);
    if (status != OPENXCVR_OK) {
        return status;
    }
    /* The same gates openxcvr_observe_basic applies. */
    switch (family) {
    case OPENXCVR_SPEC_CMIS:
        status = openxcvr_priv_verify_cmis_revision(
            revision_major, revision_minor, ranges, count
        );
        if (status != OPENXCVR_OK) {
            return status;
        }
        break;
    case OPENXCVR_SPEC_SFF8636:
    case OPENXCVR_SPEC_SFF8472: {
        const openxcvr_catalog_row_t *row = openxcvr_priv_plan_family_gate(
            family, table, revision_major, revision_minor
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
        if (!openxcvr_priv_compliance_admits(
                family, bytes[0], revision_major, revision_minor)) {
            /* The module's reported compliance does not admit a decode at
             * the schema revision: no monitor byte is planned. The code
             * and its meaning stay retrievable through
             * openxcvr_observe_basic on the prelude bytes. */
            return OPENXCVR_ERR_UNSUPPORTED_REVISION;
        }
        break;
    }
    default:
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    /* The monitors' spans, each field followed by its external-calibration
     * constants when its discriminator byte says the external variant. */
    openxcvr_planned_read_t reads[PLAN_MAX_READS];
    size_t n = 0;
    const struct {
        const char *page;
        const char *name;
    } five[5] = {
        {monitors->temperature.page_id, monitors->temperature.field_name},
        {monitors->supply.page_id, monitors->supply.field_name},
        {monitors->bias.page_id, monitors->bias.field_name},
        {monitors->tx_power.page_id, monitors->tx_power.field_name},
        {monitors->rx_power.page_id, monitors->rx_power.field_name},
    };
    for (size_t i = 0; i < 5; ++i) {
        const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
            table, five[i].page, five[i].name, revision_major, revision_minor
        );
        if (row == NULL || !plan_push(reads, &n, row_span(row), row->name)) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        if (!row->has_discriminator) {
            continue;
        }
        const openxcvr_range discriminator = openxcvr_priv_loc_range(&row->discriminator.loc);
        const uint8_t *bytes = openxcvr_priv_supplied_at(ranges, count, discriminator);
        if (bytes == NULL) {
            return OPENXCVR_ERR_INSUFFICIENT_INPUT;
        }
        if ((*bytes & (1u << row->discriminator.bit)) == 0) {
            continue;
        }
        if (row->scaling.kind == OPENXCVR_SCALING_LINEAR) {
            if (!plan_push(
                    reads, &n, openxcvr_priv_loc_range(&row->scaling.linear.slope), row->name)
                || !plan_push(
                    reads, &n, openxcvr_priv_loc_range(&row->scaling.linear.offset), row->name)) {
                return OPENXCVR_ERR_INVALID_ARGUMENT;
            }
        } else if (row->scaling.kind == OPENXCVR_SCALING_POLYNOMIAL) {
            for (size_t slot = 0; slot < 5; ++slot) {
                if (!plan_push(
                        reads, &n,
                        openxcvr_priv_loc_range(&row->scaling.poly.coefficients[slot]),
                        row->name)) {
                    return OPENXCVR_ERR_INVALID_ARGUMENT;
                }
            }
        }
    }
    /* CMIS: the TxBiasCurrentScalingFactor advertisement, when a planned
     * monitor's scaling is qualified by it (the same test
     * apply_bias_advertisement uses). */
    if (family == OPENXCVR_SPEC_CMIS) {
        const openxcvr_catalog_row_t *bias = openxcvr_priv_find_row(
            table, monitors->bias.page_id, monitors->bias.field_name, revision_major, revision_minor
        );
        if (bias == NULL) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        if (openxcvr_priv_row_scaling_needs_bias_advertisement(bias)) {
            const openxcvr_catalog_row_t *advertisement = openxcvr_priv_find_row(
                &openxcvr_cmis_catalog, "CmisPage01hAdvertising",
                "tx_bias_current_scaling_factor", revision_major, revision_minor
            );
            if (advertisement == NULL
                || !plan_push(
                    reads, &n, openxcvr_priv_row_range_bank0(advertisement),
                    advertisement->name)) {
                return OPENXCVR_ERR_INVALID_ARGUMENT;
            }
        }
    }
    *out_count = n;
    if (out == NULL) {
        return OPENXCVR_OK;
    }
    if (capacity < n) {
        return OPENXCVR_ERR_SHORT_BUFFER;
    }
    memcpy(out, reads, n * sizeof(reads[0]));
    return OPENXCVR_OK;
}

/* ─── Stage 1b field read plan: two-round admission ──────────────────── */

/* Push one raw read candidate into the fixed per-call scratch. Rule 19's
 * bound covers every contributor by construction; the guard fails
 * closed rather than writing past the scratch. */
static int plan_candidate_push(
    openxcvr_planned_read_t *planned, size_t *count, size_t cap,
    openxcvr_range range, const char *purpose
) {
    if (*count >= cap) {
        return 0;
    }
    planned[(*count)++] = openxcvr_priv_make_planned(range, purpose);
    return 1;
}

/* A refusal record for one entry; the caller fills the reason's detail. */
static openxcvr_field_admission_refusal_t make_admission_refusal(
    const openxcvr_resolved_field_t *entry,
    openxcvr_field_admission_reason_t reason
) {
    openxcvr_field_admission_refusal_t refusal;
    memset(&refusal, 0, sizeof(refusal));
    refusal.field = entry->row->name;
    refusal.has_lane = entry->has_lane;
    refusal.lane = entry->lane;
    refusal.reason = reason;
    return refusal;
}

/* One admitted entry's remaining decode dependencies (rule 15), in Rust
 * order (rule 17): the variant discriminator, then the declared external
 * linear constants or polynomial coefficients — planned from metadata
 * for every admitted row of those kinds, never conditionally on a
 * discriminator byte (ruling 2). At most six ranges: one discriminator
 * plus five coefficients. */
static size_t entry_remaining_dependencies(
    const openxcvr_catalog_row_t *row, uint8_t bank,
    openxcvr_range needs[6], const char *purposes[6]
) {
    size_t count = 0;
    if (row->has_discriminator) {
        needs[count] = openxcvr_priv_loc_range_bank(&row->discriminator.loc, bank);
        purposes[count++] = row->discriminator.field;
    }
    switch (row->scaling.kind) {
    case OPENXCVR_SCALING_LINEAR:
        needs[count] = openxcvr_priv_loc_range_bank(&row->scaling.linear.slope, bank);
        purposes[count++] = row->name;
        needs[count] = openxcvr_priv_loc_range_bank(&row->scaling.linear.offset, bank);
        purposes[count++] = row->name;
        break;
    case OPENXCVR_SCALING_POLYNOMIAL:
        for (size_t c = 0; c < 5; ++c) {
            needs[count] = openxcvr_priv_loc_range_bank(&row->scaling.poly.coefficients[c], bank);
            purposes[count++] = row->name;
        }
        break;
    default:
        break;
    }
    return count;
}

/* Rule 19 raw-candidate bound for the remaining round: own range plus
 * discriminator plus at most five polynomial coefficients per entry, plus
 * the one shared advertisement. */
#define FIELD_REMAINING_MAX_CANDIDATES (7 * OPENXCVR_FIELD_PLAN_MAX_ENTRIES + 1)

/* Per-entry outcome scratch. A refused entry never carries a requirement
 * (one exists only while the entry is admitted, and refusing it drops the
 * requirement — including the shared-advertisement refusals), so the two
 * records share one slot: the lean per-entry storage rule 19 bounds. */
typedef union entry_outcome {
    openxcvr_field_admission_refusal_t refusal;
    openxcvr_acquisition_requirement_t requirement;
} entry_outcome_t;

/* Stage 1b C entry points, declared in observation.h: the prelude round
 * (gate plus Equals prerequisite ranges, effect-checked and coalesced)
 * and the remaining round (self-contained admission from the supplied
 * prelude bytes, with typed refusals, per-admitted-entry reads and
 * selector-acquisition requirements). */
openxcvr_status openxcvr_field_read_prelude(
    openxcvr_spec_kind_t family,
    uint8_t revision_major, uint8_t revision_minor,
    const openxcvr_resolved_field_t *entries, size_t entry_count,
    openxcvr_planned_read_t *reads, size_t read_capacity, size_t *read_count,
    openxcvr_field_plan_refusal_t *refusals,
    size_t refusal_capacity, size_t *refusal_count
) {
    const openxcvr_family_catalog_t *table = NULL;
    openxcvr_status status = openxcvr_priv_plan_table(
        family, revision_major, revision_minor, &table, NULL
    );
    if (status != OPENXCVR_OK) {
        return status;
    }
    if (entries == NULL && entry_count != 0) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    /* Ruling 4: the entry-count bound precedes any traversal of the
     * entries (rule 3: oversize is OUT_OF_RANGE, never trimmed). */
    if (entry_count > OPENXCVR_FIELD_PLAN_MAX_ENTRIES) {
        return OPENXCVR_ERR_OUT_OF_RANGE;
    }
    if ((reads == NULL && read_capacity != 0)
        || (refusals == NULL && refusal_capacity != 0) || read_count == NULL
        || refusal_count == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    status = openxcvr_priv_validate_field_entries(
        entries, entry_count, family, revision_major, revision_minor
    );
    if (status != OPENXCVR_OK) {
        return status;
    }

    /* Per-call fixed scratch, no allocation: entry_count is bounded above,
     * so candidates are at most entry_count + 1 (one prerequisite per
     * surviving entry plus the shared gate) and refusals at most one per
     * entry. Refusals are recorded per entry (rule 18) and published in
     * input-entry order across both passes, exactly as remaining
     * publishes its per-entry outcomes. */
    openxcvr_planned_read_t planned[OPENXCVR_FIELD_PLAN_MAX_ENTRIES + 1];
    openxcvr_field_plan_refusal_t entry_refusal[OPENXCVR_FIELD_PLAN_MAX_ENTRIES];
    unsigned char entry_refused[OPENXCVR_FIELD_PLAN_MAX_ENTRIES];
    size_t planned_count = 0;

    /* Pass 1 — each entry's Equals presence prerequisite (bank per the
     * prerequisite's own policy): an effect-tainted prerequisite refuses
     * its entry with no range; a clean one is planned. Unconditional and
     * Unsupported entries add nothing here. */
    for (size_t i = 0; i < entry_count; ++i) {
        const openxcvr_resolved_field_t *entry = &entries[i];
        entry_refused[i] = 0;
        if (entry->row->presence_kind != OPENXCVR_PRESENCE_EQUALS) {
            continue;
        }
        const openxcvr_prerequisite_equals_t *prereq = &entry->row->presence_equals;
        const openxcvr_range range = openxcvr_priv_prereq_range(entry, prereq);
        openxcvr_field_plan_refusal_reason_t reason;
        if (openxcvr_priv_field_restrictive_effect(
                table, revision_major, revision_minor, range, &reason)) {
            entry_refusal[i].field = entry->row->name;
            entry_refusal[i].has_lane = entry->has_lane;
            entry_refusal[i].lane = entry->lane;
            entry_refusal[i].reason = reason;
            entry_refused[i] = 1;
        } else {
            planned[planned_count++] = openxcvr_priv_make_planned(range, prereq->field);
        }
    }

    /* Pass 2 — the family gate byte (CMIS lower-memory revision row; the
     * SFF compliance row), planned only while an entry survives; an
     * effectful gate refuses every surviving entry and removes their
     * contributions. */
    int any_survivor = 0;
    for (size_t i = 0; i < entry_count; ++i) {
        if (!entry_refused[i]) {
            any_survivor = 1;
            break;
        }
    }
    if (any_survivor) {
        const openxcvr_catalog_row_t *gate =
            openxcvr_priv_plan_family_gate(family, table, revision_major, revision_minor);
        if (gate == NULL) {
            /* No gate row is a catalog defect: fail closed. */
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        if (!openxcvr_priv_plan_row_range_valid(gate)) {
            /* An out-of-contract gate range is a catalog defect: fail
             * closed, exactly as Rust gate_range.validate() does. */
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        const openxcvr_range gate_range = openxcvr_priv_row_range_bank0(gate);
        openxcvr_field_plan_refusal_reason_t reason;
        if (openxcvr_priv_field_restrictive_effect(
                table, revision_major, revision_minor, gate_range, &reason)) {
            for (size_t i = 0; i < entry_count; ++i) {
                if (entry_refused[i]) {
                    continue;
                }
                entry_refusal[i].field = entries[i].row->name;
                entry_refusal[i].has_lane = entries[i].has_lane;
                entry_refusal[i].lane = entries[i].lane;
                entry_refusal[i].reason = reason;
                entry_refused[i] = 1;
            }
            planned_count = 0;
        } else {
            planned[planned_count++] = openxcvr_priv_make_planned(gate_range, gate->name);
        }
    }

    status = openxcvr_priv_coalesce_planned_reads(planned, &planned_count);
    if (status != OPENXCVR_OK) {
        return status;
    }
    size_t refusal_total = 0;
    for (size_t i = 0; i < entry_count; ++i) {
        if (entry_refused[i]) {
            refusal_total++;
        }
    }

    /* Transactional publication: the complete result exists before any
     * caller-visible write; a short non-NULL destination sets both counts
     * and writes no array, and a NULL array with capacity zero queries. */
    if ((reads != NULL && read_capacity < planned_count)
        || (refusals != NULL && refusal_capacity < refusal_total)) {
        *read_count = planned_count;
        *refusal_count = refusal_total;
        return OPENXCVR_ERR_SHORT_BUFFER;
    }
    if (reads != NULL) {
        memcpy(reads, planned, planned_count * sizeof(reads[0]));
    }
    if (refusals != NULL) {
        size_t written = 0;
        for (size_t i = 0; i < entry_count; ++i) {
            if (entry_refused[i]) {
                refusals[written++] = entry_refusal[i];
            }
        }
    }
    *read_count = planned_count;
    *refusal_count = refusal_total;
    return OPENXCVR_OK;
}

openxcvr_status openxcvr_field_read_remaining(
    openxcvr_spec_kind_t family,
    uint8_t revision_major, uint8_t revision_minor,
    const openxcvr_resolved_field_t *entries, size_t entry_count,
    const openxcvr_range_observation *ranges, size_t range_count,
    openxcvr_planned_read_t *reads, size_t read_capacity, size_t *read_count,
    openxcvr_field_admission_refusal_t *refusals,
    size_t refusal_capacity, size_t *refusal_count,
    openxcvr_acquisition_requirement_t *acquisition_required,
    size_t acquisition_capacity, size_t *acquisition_count
) {
    const openxcvr_family_catalog_t *table = NULL;
    openxcvr_status status = openxcvr_priv_plan_table(
        family, revision_major, revision_minor, &table, NULL
    );
    if (status != OPENXCVR_OK) {
        return status;
    }
    if (entries == NULL && entry_count != 0) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    /* Ruling 4: the entry-count bound precedes any traversal of the
     * entries (rule 3: oversize is OUT_OF_RANGE, never trimmed). */
    if (entry_count > OPENXCVR_FIELD_PLAN_MAX_ENTRIES) {
        return OPENXCVR_ERR_OUT_OF_RANGE;
    }
    if ((reads == NULL && read_capacity != 0)
        || (refusals == NULL && refusal_capacity != 0)
        || (acquisition_required == NULL && acquisition_capacity != 0)
        || read_count == NULL || refusal_count == NULL
        || acquisition_count == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    status = openxcvr_priv_validate_field_entries(
        entries, entry_count, family, revision_major, revision_minor
    );
    if (status != OPENXCVR_OK) {
        return status;
    }
    /* Rule 9: the view is required (non-NULL even when empty, matching
     * basic_read_remaining and observe_field_ctx) and fully validated —
     * including windows no entry reads — before anything is published. */
    if (ranges == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    status = openxcvr_priv_validate_view(ranges, range_count);
    if (status != OPENXCVR_OK) {
        return status;
    }

    /* Per-call fixed automatic scratch (rule 19): raw candidates
     * coalesced in place, no duplicate candidate arrays; per-entry outcome
     * storage and admission state, each bounded by the entry bound. No
     * dynamic allocation, VLA or global mutable buffer. */
    openxcvr_planned_read_t planned[FIELD_REMAINING_MAX_CANDIDATES];
    entry_outcome_t outcome[OPENXCVR_FIELD_PLAN_MAX_ENTRIES];
    unsigned char entry_refused[OPENXCVR_FIELD_PLAN_MAX_ENTRIES];
    unsigned char entry_required[OPENXCVR_FIELD_PLAN_MAX_ENTRIES];
    size_t planned_count = 0;

    for (size_t i = 0; i < entry_count; ++i) {
        entry_refused[i] = 0;
        entry_required[i] = 0;
    }

    /* Rule 12, the gate first: the family gate byte decides for every
     * entry before any per-entry rule — a restrictive effect on its range,
     * a missing byte, a CMIS byte 1 naming another or unknown revision,
     * or an SFF compliance code that does not admit a decode at the schema
     * revision. These are per-entry refusals in a result record (rule 13),
     * never the function-level statuses basic_read_remaining returns. */
    if (entry_count != 0) {
        const openxcvr_catalog_row_t *gate =
            openxcvr_priv_plan_family_gate(family, table, revision_major, revision_minor);
        if (gate == NULL) {
            /* No gate row is a catalog defect: fail closed. */
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        if (!openxcvr_priv_plan_row_range_valid(gate)) {
            /* An out-of-contract gate range is a catalog defect: fail
             * closed, exactly as Rust gate_range.validate() does. */
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        const openxcvr_range gate_range = openxcvr_priv_row_range_bank0(gate);
        openxcvr_field_plan_refusal_reason_t reason;
        if (openxcvr_priv_field_restrictive_effect(
                table, revision_major, revision_minor, gate_range, &reason)) {
            for (size_t i = 0; i < entry_count; ++i) {
                outcome[i].refusal = make_admission_refusal(
                    &entries[i], OPENXCVR_FIELD_ADMISSION_EFFECT);
                outcome[i].refusal.detail.effect = reason;
                entry_refused[i] = 1;
            }
        } else {
            uint8_t gate_bytes[8];
            if (!openxcvr_priv_supplied_fragmented_bytes(
                    ranges, range_count, gate_range, gate_bytes,
                    sizeof gate_bytes)) {
                for (size_t i = 0; i < entry_count; ++i) {
                    outcome[i].refusal = make_admission_refusal(
                        &entries[i], OPENXCVR_FIELD_ADMISSION_PRELUDE_MISSING);
                    outcome[i].refusal.detail.prelude_missing = gate_range;
                    entry_refused[i] = 1;
                }
            } else {
                const uint8_t gate_byte = gate_bytes[0];
                const int admits = family == OPENXCVR_SPEC_CMIS
                    ? openxcvr_priv_cmis_revision_admits(
                          gate_byte, revision_major, revision_minor)
                    : openxcvr_priv_compliance_admits(
                          family, gate_byte, revision_major, revision_minor);
                if (!admits) {
                    for (size_t i = 0; i < entry_count; ++i) {
                        outcome[i].refusal = make_admission_refusal(
                            &entries[i],
                            family == OPENXCVR_SPEC_CMIS
                                ? OPENXCVR_FIELD_ADMISSION_UNSUPPORTED_REVISION
                                : OPENXCVR_FIELD_ADMISSION_COMPLIANCE_REFUSED);
                        if (family == OPENXCVR_SPEC_CMIS) {
                            /* Rule 13: the byte still names what it reports,
                             * known or not. */
                            outcome[i].refusal.detail.unsupported_revision.family =
                                OPENXCVR_SPEC_CMIS;
                            outcome[i].refusal.detail.unsupported_revision.major =
                                (uint8_t)(gate_byte >> 4);
                            outcome[i].refusal.detail.unsupported_revision.minor =
                                (uint8_t)(gate_byte & 0x0f);
                        } else {
                            outcome[i].refusal.detail.compliance_code = gate_byte;
                        }
                        entry_refused[i] = 1;
                    }
                }
            }
        }
    }

    /* The shared CMIS TxBiasCurrentScalingFactor advertisement (rule 12,
     * shared dependency effect), resolved lazily on the first admitted
     * dependent — a refused decode needs no advertisement — and reused for
     * every later one. State: 0 unresolved, 1 clean, 2 effectful. */
    const openxcvr_catalog_row_t *advertisement = NULL;
    openxcvr_field_plan_refusal_reason_t advertisement_reason;
    int advertisement_state = 0;

    /* Rules 2-4 of the rule 12 precedence, per entry in input order; the
     * first matching rule wins. */
    for (size_t i = 0; i < entry_count; ++i) {
        if (entry_refused[i]) {
            continue;
        }
        const openxcvr_resolved_field_t *entry = &entries[i];
        const openxcvr_catalog_row_t *row = entry->row;

        /* UnsupportedPresence. */
        if (row->presence_kind == OPENXCVR_PRESENCE_UNSUPPORTED) {
            outcome[i].refusal = make_admission_refusal(
                entry, OPENXCVR_FIELD_ADMISSION_UNSUPPORTED_PRESENCE);
            outcome[i].refusal.detail.unsupported_presence_expr =
                row->presence_expr;
            entry_refused[i] = 1;
            continue;
        }

        /* The Equals prerequisite the prelude round acquired: its range is
         * effect-checked before its bytes are read, its raw code is
         * extracted exactly as the core decoder extracts it (rule 14), and
         * failed extraction is a typed undecodable refusal, never a
         * fabricated actual. */
        if (row->presence_kind == OPENXCVR_PRESENCE_EQUALS) {
            const openxcvr_prerequisite_equals_t *prereq = &row->presence_equals;
            const openxcvr_range prereq_loc = openxcvr_priv_prereq_range(entry, prereq);
            openxcvr_field_plan_refusal_reason_t reason;
            if (openxcvr_priv_field_restrictive_effect(
                    table, revision_major, revision_minor, prereq_loc, &reason)) {
                outcome[i].refusal =
                    make_admission_refusal(entry, OPENXCVR_FIELD_ADMISSION_EFFECT);
                outcome[i].refusal.detail.effect = reason;
                entry_refused[i] = 1;
                continue;
            }
            uint8_t prereq_bytes[8];
            if (!openxcvr_priv_supplied_fragmented_bytes(
                    ranges, range_count, prereq_loc, prereq_bytes,
                    sizeof prereq_bytes)) {
                outcome[i].refusal = make_admission_refusal(
                    entry, OPENXCVR_FIELD_ADMISSION_PRELUDE_MISSING);
                outcome[i].refusal.detail.prelude_missing = prereq_loc;
                entry_refused[i] = 1;
                continue;
            }
            uint64_t raw = 0;
            if (!openxcvr_priv_prereq_raw(prereq, prereq_bytes, &raw)) {
                outcome[i].refusal = make_admission_refusal(
                    entry, OPENXCVR_FIELD_ADMISSION_PREREQUISITE_UNDECODABLE);
                outcome[i].refusal.detail.prerequisite_undecodable.prerequisite =
                    prereq->field;
                entry_refused[i] = 1;
                continue;
            }
            if (raw != prereq->expected) {
                outcome[i].refusal = make_admission_refusal(
                    entry,
                    prereq->has_content_switch
                        ? OPENXCVR_FIELD_ADMISSION_VIEW_NOT_SELECTED
                        : OPENXCVR_FIELD_ADMISSION_PREREQUISITE_NOT_SATISFIED);
                if (prereq->has_content_switch) {
                    outcome[i].refusal.detail.view_not_selected.selector =
                        prereq->field;
                    outcome[i].refusal.detail.view_not_selected.expected =
                        prereq->expected;
                    outcome[i].refusal.detail.view_not_selected.actual = raw;
                } else {
                    outcome[i].refusal.detail.prerequisite_not_satisfied.prerequisite =
                        prereq->field;
                    outcome[i].refusal.detail.prerequisite_not_satisfied.expected =
                        prereq->expected;
                    outcome[i].refusal.detail.prerequisite_not_satisfied.actual = raw;
                }
                entry_refused[i] = 1;
                continue;
            }
        }

        /* Own-data effect, then the remaining decode dependencies, each
         * effect-checked: a tainted one refuses the entry and drops
         * everything it contributed in this iteration. */
        const size_t entry_start = planned_count;
        openxcvr_field_plan_refusal_reason_t reason;
        if (openxcvr_priv_field_restrictive_effect(
                table, revision_major, revision_minor, entry->range, &reason)) {
            outcome[i].refusal =
                make_admission_refusal(entry, OPENXCVR_FIELD_ADMISSION_EFFECT);
            outcome[i].refusal.detail.effect = reason;
            entry_refused[i] = 1;
            continue;
        }
        if (!plan_candidate_push(
                planned, &planned_count, FIELD_REMAINING_MAX_CANDIDATES,
                entry->range, row->name)) {
            return OPENXCVR_ERR_OUT_OF_RANGE;
        }
        openxcvr_range needs[6];
        const char *purposes[6];
        const size_t need_count =
            entry_remaining_dependencies(row, entry->range.bank, needs, purposes);
        int effect_refused = 0;
        for (size_t d = 0; d < need_count; ++d) {
            if (openxcvr_priv_field_restrictive_effect(
                    table, revision_major, revision_minor, needs[d], &reason)) {
                effect_refused = 1;
                break;
            }
            if (!plan_candidate_push(
                    planned, &planned_count, FIELD_REMAINING_MAX_CANDIDATES,
                    needs[d], purposes[d])) {
                return OPENXCVR_ERR_OUT_OF_RANGE;
            }
        }
        if (effect_refused) {
            outcome[i].refusal =
                make_admission_refusal(entry, OPENXCVR_FIELD_ADMISSION_EFFECT);
            outcome[i].refusal.detail.effect = reason;
            entry_refused[i] = 1;
            planned_count = entry_start;
            continue;
        }

        /* The shared advertisement, for admitted laser-bias-scaled entries
         * only (rule 12's shared-dependency effect, at its entry position
         * in the refusal order — rule 18). */
        if (family == OPENXCVR_SPEC_CMIS
            && openxcvr_priv_row_scaling_needs_bias_advertisement(row)) {
            if (advertisement_state == 0) {
                advertisement = openxcvr_priv_find_row(
                    &openxcvr_cmis_catalog, "CmisPage01hAdvertising",
                    "tx_bias_current_scaling_factor", revision_major,
                    revision_minor);
                if (advertisement == NULL) {
                    /* No advertisement row is a catalog defect: fail closed. */
                    return OPENXCVR_ERR_INVALID_ARGUMENT;
                }
                if (!openxcvr_priv_plan_row_range_valid(advertisement)) {
                    /* An out-of-contract advertisement range is a catalog
                     * defect: fail closed, exactly as Rust
                     * advertisement_range.validate() does. */
                    return OPENXCVR_ERR_INVALID_ARGUMENT;
                }
                advertisement_state = openxcvr_priv_field_restrictive_effect(
                    table, revision_major, revision_minor,
                    openxcvr_priv_row_range_bank0(advertisement),
                    &advertisement_reason)
                    ? 2
                    : 1;
            }
            if (advertisement_state == 2) {
                outcome[i].refusal = make_admission_refusal(
                    entry, OPENXCVR_FIELD_ADMISSION_EFFECT);
                outcome[i].refusal.detail.effect = advertisement_reason;
                entry_refused[i] = 1;
                planned_count = entry_start;
                continue;
            }
        }

        /* Admitted (rule 18): a content-multiplexed entry additionally
         * requires selector-acquisition evidence with these coordinates —
         * a requirement, not authorization. */
        if (row->presence_kind == OPENXCVR_PRESENCE_EQUALS
            && row->presence_equals.has_content_switch) {
            const openxcvr_prerequisite_equals_t *prereq =
                &row->presence_equals;
            const uint8_t bank = prereq->banked ? entry->range.bank : 0;
            memset(&outcome[i].requirement, 0, sizeof(outcome[i].requirement));
            outcome[i].requirement.field = row->name;
            outcome[i].requirement.has_lane = entry->has_lane;
            outcome[i].requirement.lane = entry->lane;
            outcome[i].requirement.selector_range =
                openxcvr_priv_prereq_range(entry, prereq);
            outcome[i].requirement.selector_value = prereq->expected;
            outcome[i].requirement.data_range =
                openxcvr_priv_loc_range_bank(&prereq->content_switch.data, bank);
            entry_required[i] = 1;
        }
    }

    /* The one shared advertisement, after every per-entry contribution
     * (rule 17 insertion order), when a dependent stayed admitted. */
    if (advertisement_state == 1
        && !plan_candidate_push(
               planned, &planned_count, FIELD_REMAINING_MAX_CANDIDATES,
               openxcvr_priv_row_range_bank0(advertisement), advertisement->name)) {
        return OPENXCVR_ERR_OUT_OF_RANGE;
    }

    /* Coalesce in place; the 256-range output bound applies only after
     * complete coalescing, and more final reads is intrinsic OUT_OF_RANGE,
     * not SHORT_BUFFER (rule 7) — with no output touched. */
    status = openxcvr_priv_coalesce_planned_reads(planned, &planned_count);
    if (status != OPENXCVR_OK) {
        return status;
    }

    size_t refusal_total = 0;
    size_t requirement_total = 0;
    for (size_t i = 0; i < entry_count; ++i) {
        if (entry_refused[i]) {
            refusal_total++;
        } else if (entry_required[i]) {
            requirement_total++;
        }
    }

    /* Rules 5-7, transactional publication over the three outputs: the
     * complete result exists before any caller-visible write; on any short
     * non-NULL destination every count is set and no array is written; a
     * NULL array with capacity zero queries that output independently. */
    if ((reads != NULL && read_capacity < planned_count)
        || (refusals != NULL && refusal_capacity < refusal_total)
        || (acquisition_required != NULL
            && acquisition_capacity < requirement_total)) {
        *read_count = planned_count;
        *refusal_count = refusal_total;
        *acquisition_count = requirement_total;
        return OPENXCVR_ERR_SHORT_BUFFER;
    }
    if (reads != NULL) {
        memcpy(reads, planned, planned_count * sizeof(reads[0]));
    }
    if (refusals != NULL) {
        size_t written = 0;
        for (size_t i = 0; i < entry_count; ++i) {
            if (entry_refused[i]) {
                refusals[written++] = outcome[i].refusal;
            }
        }
    }
    if (acquisition_required != NULL) {
        size_t written = 0;
        for (size_t i = 0; i < entry_count; ++i) {
            if (entry_required[i]) {
                acquisition_required[written++] = outcome[i].requirement;
            }
        }
    }
    *read_count = planned_count;
    *refusal_count = refusal_total;
    *acquisition_count = requirement_total;
    return OPENXCVR_OK;
}
