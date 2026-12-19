/* Stage-1 prerequisite admission, supplied-range validation/lookup, bit/field
 * extraction, CMIS laser-bias advertisement scaling, SFF-8472 external
 * calibration, and single-field observation decoding. Mirrors
 * openxcvr_core::observation::observe_field. */
#include "observation_internal.h"
#include "enums/cmis_scaling.h"

#include <math.h>
#include <string.h>

static const char COMPLIANCE_BYTE_NOT_SUPPLIED[] =
    "revision compliance byte not supplied; module revision undetermined";

/* ─── supplied-byte view ────────────────────────────────────────────────── */

/* Mirrors Rust Range::validate: a seven-bit I2C address, a nonzero
 * length and an end within the 256-byte window (rule 9). */
static int range_valid(openxcvr_range range) {
    return range.address <= 0x7f && range.len != 0
        && (uint32_t)range.offset + range.len <= 256;
}

static int ranges_overlap(openxcvr_range a, openxcvr_range b) {
    return a.address == b.address && a.bank == b.bank && a.page == b.page
        && (uint32_t)a.offset < (uint32_t)b.offset + b.len
        && (uint32_t)b.offset < (uint32_t)a.offset + a.len;
}

/* Structural validation, mirroring the Rust Snapshot::validate refusals
 * that the identity surface also enforces. */
OPENXCVR_INTERNAL openxcvr_status openxcvr_priv_validate_view(
    const openxcvr_range_observation *ranges, size_t count
) {
    for (size_t i = 0; i < count; ++i) {
        if (!range_valid(ranges[i].range)) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        if (ranges[i].present
            && (ranges[i].bytes == NULL || ranges[i].len != ranges[i].range.len)) {
            return OPENXCVR_ERR_INVALID_ARGUMENT;
        }
        for (size_t j = 0; j < i; ++j) {
            if (ranges[i].present && ranges[j].present
                && ranges_overlap(ranges[i].range, ranges[j].range)) {
                return OPENXCVR_ERR_INVALID_ARGUMENT;
            }
        }
    }
    return OPENXCVR_OK;
}

/* Bytes at a location, or NULL when not supplied. */
OPENXCVR_INTERNAL const uint8_t *openxcvr_priv_supplied_at(
    const openxcvr_range_observation *ranges, size_t count, openxcvr_range range
) {
    for (size_t i = 0; i < count; ++i) {
        const openxcvr_range seen = ranges[i].range;
        if (!ranges[i].present || seen.address != range.address || seen.bank != range.bank
            || seen.page != range.page) {
            continue;
        }
        if (seen.offset <= range.offset
            && (uint32_t)seen.offset + seen.len >= (uint32_t)range.offset + range.len) {
            return ranges[i].bytes + (range.offset - seen.offset);
        }
    }
    return NULL;
}

/* Bytes at a range assembled from whatever present observations supply
 * them — adjacent fragments jointly supply a multi-byte range, exactly
 * as Rust supplied_bytes assembles it (rule 9); supplied_at's single
 * covering observation is not enough here. Fills out[0 .. min(len, cap))
 * and returns 1 only when every byte of the range is present; any
 * missing byte returns 0. The view is already validated, so present
 * observations never overlap within one window and each byte has one
 * source. */
OPENXCVR_INTERNAL int openxcvr_priv_supplied_fragmented_bytes(
    const openxcvr_range_observation *ranges, size_t count,
    openxcvr_range range, uint8_t *out, size_t cap
) {
    const size_t fill = range.len < cap ? (size_t)range.len : cap;
    const uint8_t *contiguous = openxcvr_priv_supplied_at(ranges, count, range);
    if (contiguous != NULL) {
        if (fill != 0) memcpy(out, contiguous, fill);
        return 1;
    }
    for (size_t k = 0; k < range.len; ++k) {
        const uint32_t at = (uint32_t)range.offset + (uint32_t)k;
        const uint8_t *byte = NULL;
        for (size_t i = 0; i < count; ++i) {
            const openxcvr_range seen = ranges[i].range;
            if (!ranges[i].present || seen.address != range.address
                || seen.bank != range.bank || seen.page != range.page) {
                continue;
            }
            if ((uint32_t)seen.offset <= at
                && at < (uint32_t)seen.offset + seen.len) {
                byte = ranges[i].bytes + (size_t)(at - seen.offset);
                break;
            }
        }
        if (byte == NULL) {
            return 0;
        }
        if (k < fill) {
            out[k] = *byte;
        }
    }
    return 1;
}

/* ─── bit and field extraction ──────────────────────────────────────────── */

static void set_state(
    openxcvr_observation_t *out, const openxcvr_resolved_field_t *entry,
    openxcvr_observation_state_t state
) {
    memset(out, 0, sizeof(*out));
    out->state = state;
    out->field = entry->row->name;
    out->has_lane = entry->has_lane;
    out->lane = entry->lane;
}

static uint64_t extract_subbyte(uint8_t byte, uint8_t bit_offset, uint16_t bit_width) {
    uint32_t width = bit_width > 8 ? 8 : bit_width;
    if (width == 0) {
        width = 1;
    }
    const uint64_t mask = (1ull << width) - 1;
    return ((uint64_t)byte >> bit_offset) & mask;
}

static uint64_t read_u64le(const uint8_t *bytes) {
    uint64_t value = 0;
    for (size_t i = 0; i < 8; ++i) {
        value |= (uint64_t)bytes[i] << (8 * i);
    }
    return value;
}

static uint64_t read_u64be(const uint8_t *bytes) {
    uint64_t value = 0;
    for (size_t i = 0; i < 8; ++i) {
        value = (value << 8) | (uint64_t)bytes[i];
    }
    return value;
}

/* Raw bit pattern of the field at its location. */
static int extract_raw(
    const openxcvr_resolved_field_t *entry, const uint8_t *bytes, uint16_t len, uint64_t *raw
) {
    switch (entry->row->kind) {
    case OPENXCVR_FIELD_BOOL:
    case OPENXCVR_FIELD_U2:
    case OPENXCVR_FIELD_U3:
    case OPENXCVR_FIELD_U4:
    case OPENXCVR_FIELD_U5:
    case OPENXCVR_FIELD_U6:
    case OPENXCVR_FIELD_U7:
    case OPENXCVR_FIELD_U8:
    case OPENXCVR_FIELD_I8:
        if (len < 1 || entry->bit_offset >= 8) {
            return 0;
        }
        *raw = extract_subbyte(bytes[0], entry->bit_offset, entry->row->bit_width);
        return 1;
    case OPENXCVR_FIELD_ENUM_REF:
        if (entry->row->len == 2) {
            if (len < 2 || entry->bit_offset >= 16) {
                return 0;
            }
            *raw = openxcvr_priv_read_u16be(bytes);
        } else {
            if (len < 1 || entry->bit_offset >= 8) {
                return 0;
            }
            *raw = bytes[0];
        }
        return 1;
    case OPENXCVR_FIELD_U16BE:
    case OPENXCVR_FIELD_F16BE:
    case OPENXCVR_FIELD_X16BE:
    case OPENXCVR_FIELD_I16BE:
        if (len < 2 || entry->bit_offset >= 16) {
            return 0;
        }
        *raw = openxcvr_priv_read_u16be(bytes);
        return 1;
    case OPENXCVR_FIELD_U16LE:
        if (len < 2 || entry->bit_offset >= 16) {
            return 0;
        }
        *raw = openxcvr_priv_read_u16le(bytes);
        return 1;
    case OPENXCVR_FIELD_U32BE:
    case OPENXCVR_FIELD_I32BE:
        if (len < 4 || entry->bit_offset >= 32) {
            return 0;
        }
        *raw = openxcvr_priv_read_u32be(bytes);
        return 1;
    case OPENXCVR_FIELD_U64LE:
        if (len < 8 || entry->bit_offset >= 64) {
            return 0;
        }
        *raw = read_u64le(bytes);
        return 1;
    case OPENXCVR_FIELD_U64BE:
        if (len < 8 || entry->bit_offset >= 64) {
            return 0;
        }
        *raw = read_u64be(bytes);
        return 1;
    default:
        return 0;
    }
}

/* ─── SFF-8472 external calibration ────────────────────────────────────── */

/* External-calibration discriminator: 1 when the external encoding
 * applies, 0 when internal, -1 when the byte is not supplied. */
static int discriminator_is_external(
    const openxcvr_resolved_field_t *entry, const openxcvr_range_observation *ranges, size_t count
) {
    if (!entry->row->has_discriminator) {
        return 0;
    }
    const openxcvr_field_loc_t *loc = &entry->row->discriminator.loc;
    const openxcvr_range range = {loc->address, 0, loc->page, (uint8_t)loc->offset, 1};
    uint8_t byte;
    if (!openxcvr_priv_supplied_fragmented_bytes(ranges, count, range, &byte, 1)) {
        return -1;
    }
    return (byte & (1u << entry->row->discriminator.bit)) != 0;
}

/* 1 with slope and offset set, 0 when the constants are not supplied. */
static int external_linear_bytes(
    const openxcvr_resolved_field_t *entry, const openxcvr_range_observation *ranges, size_t count,
    double *slope, double *offset
) {
    const openxcvr_external_linear_t *external = &entry->row->scaling.linear;
    const openxcvr_range slope_range = {
        external->slope.address, 0, external->slope.page, (uint8_t)external->slope.offset, 2
    };
    const openxcvr_range offset_range = {
        external->offset.address, 0, external->offset.page, (uint8_t)external->offset.offset, 2
    };
    uint8_t slope_bytes[2], offset_bytes[2];
    if (!openxcvr_priv_supplied_fragmented_bytes(ranges, count, slope_range, slope_bytes, sizeof(slope_bytes))
        || !openxcvr_priv_supplied_fragmented_bytes(ranges, count, offset_range, offset_bytes, sizeof(offset_bytes))) {
        return 0;
    }
    *slope = (double)openxcvr_priv_read_u16be(slope_bytes) / 256.0;
    *offset = (double)openxcvr_priv_read_i16be(offset_bytes);
    return 1;
}

/* 1 with *coefficients set (degree 0..4), 0 when not supplied. */
static int external_poly_bytes(
    const openxcvr_resolved_field_t *entry, const openxcvr_range_observation *ranges, size_t count,
    double *coefficients
) {
    const openxcvr_external_poly_t *external = &entry->row->scaling.poly;
    for (size_t i = 0; i < 5; ++i) {
        const openxcvr_range range = {
            external->coefficients[i].address, 0, external->coefficients[i].page,
            (uint8_t)external->coefficients[i].offset, 4
        };
        uint8_t bytes[4];
        if (!openxcvr_priv_supplied_fragmented_bytes(ranges, count, range, bytes, sizeof(bytes))) {
            return 0;
        }
        coefficients[i] = (double)openxcvr_priv_read_f32be(bytes);
    }
    return 1;
}

/* ─── SFF revision-compliance gate ─────────────────────────────────────── */

/* The SFF revision gate for one resolved field: 1 (with *out set) when the
 * snapshot's compliance byte does not admit a decode at the entry's
 * revision, 0 when it does (or the family has no gate). */
static int sff_compliance_refusal(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    openxcvr_observation_t *out
) {
    const char *page = NULL;
    const char *name = NULL;
    if (!openxcvr_priv_compliance_field(entry->family, &page, &name)) {
        return 0;
    }
    const openxcvr_family_catalog_t *table = openxcvr_catalog_table(entry->family);
    const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
        table, page, name, entry->revision_major, entry->revision_minor
    );
    set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_REVISION);
    if (row == NULL) {
        /* No compliance row is a catalog defect: fail closed. */
        out->note = "revision compliance field not in catalog";
        return 1;
    }
    uint8_t bytes[1];
    if (!openxcvr_priv_supplied_fragmented_bytes(
            ranges, count, openxcvr_priv_row_range_bank0(row), bytes, sizeof(bytes))) {
        out->note = COMPLIANCE_BYTE_NOT_SUPPLIED;
        return 1;
    }
    if (openxcvr_priv_compliance_admits(
            entry->family, bytes[0], entry->revision_major, entry->revision_minor)) {
        return 0;
    }
    out->note = openxcvr_priv_compliance_meaning(entry->family, bytes[0]);
    return 1;
}

/* ─── CMIS laser-bias scale advertisement ────────────────────────────────
 *
 * Every CMIS revision the schemas cover (3.0 through 5.3) defines the same
 * advertisement (page 01h byte 160 bits 4:3: 00b x1, 01b x2, 10b x4, 11b
 * reserved — CMIS 3.0 Table 45, CMIS 4.0 Table 8-42, CMIS 5.0/5.1
 * Table 8-55, CMIS 5.2 Table 8-56, CMIS 5.3 Table 8-63) and scales the
 * LaserBiasTx monitor by it ("unsigned integer in 2 uA increments, times
 * the multiplier"). No covered revision defines a fixed bias scale without
 * this advertisement. */

static const char BIAS_ADVERTISEMENT_NOTE[] =
    "TxBiasCurrentScalingFactor advertisement not supplied; laser bias scale undetermined";
static const char BIAS_RESERVED_NOTE[] = "reserved TxBiasCurrentScalingFactor code";

/* Whether a row's scaling is qualified by the TxBiasCurrentScalingFactor
 * advertisement (the schema's lsb_units caveat, generated onto the row). */
OPENXCVR_INTERNAL int openxcvr_priv_row_scaling_needs_bias_advertisement(
    const openxcvr_catalog_row_t *row
) {
    const openxcvr_scaling_t *scaling = &row->scaling;
    return scaling->kind == OPENXCVR_SCALING_SCALED
        && scaling->scaled.note != NULL
        && strstr(scaling->scaled.note, "TxBiasCurrentScalingFactor") != NULL;
}

/* Apply the advertisement to one valid observation: x1/x2/x4 scale the
 * value, a missing advertisement yields no scaled value (the
 * not-supplied representation), a reserved code is invalid. */
static void apply_bias_advertisement(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    openxcvr_observation_t *observation
) {
    if (!openxcvr_priv_row_scaling_needs_bias_advertisement(entry->row)
        || observation->state != OPENXCVR_OBS_VALID) {
        return;
    }
    const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
        &openxcvr_cmis_catalog, "CmisPage01hAdvertising",
        "tx_bias_current_scaling_factor", entry->revision_major, entry->revision_minor
    );
    uint8_t bytes[1];
    if (row == NULL || !openxcvr_priv_supplied_fragmented_bytes(
            ranges, count, openxcvr_priv_row_range_bank0(row), bytes, sizeof(bytes))) {
        /* No advertisement (or no row): the scale is undetermined — the
         * value can be off by up to 4x — so no scaled value is produced. */
        observation->state = OPENXCVR_OBS_NOT_SUPPLIED;
        observation->has_value = 0;
        observation->note = BIAS_ADVERTISEMENT_NOTE;
        return;
    }
    const uint8_t code = (uint8_t)extract_subbyte(bytes[0], row->bit_offset, row->bit_width);
    const uint8_t mult = openxcvr_cmis_tx_bias_scaling_multiplier(code);
    if (mult == 0) {
        observation->state = OPENXCVR_OBS_INVALID;
        observation->has_value = 0;
        observation->note = BIAS_RESERVED_NOTE;
        return;
    }
    if (observation->has_value && observation->value.is_scaled) {
        observation->value.value *= (double)mult;
    }
    observation->note = NULL;
}

/* ─── Stage 1 admission (supplied data) ──────────────────────────────────
 *
 * Before any value is produced: the snapshot's reported CMIS revision
 * (lower memory byte 1, found through the catalog like the Rust
 * RevisionProbe), presence prerequisites (the row's presence metadata),
 * and - for prerequisites carrying content-switch metadata - a matching
 * acquisition assertion. Mirrors openxcvr_core::observation. */

static const char NOTE_SELECTOR_EVIDENCE_MISSING[] =
    "selector acquisition evidence not supplied";
static const char NOTE_SELECTOR_EVIDENCE_CONTRADICTS[] =
    "selector evidence contradicts snapshot";
static const char NOTE_VIEW_NOT_SELECTED[] = "view not selected by selector";
static const char NOTE_PREREQ_NOT_SATISFIED[] = "presence prerequisite not satisfied";
static const char NOTE_REVISION_MISSING[] =
    "CMIS revision byte not supplied; revision undetermined";
static const char NOTE_REVISION_OTHER[] =
    "revision byte reports a different revision than requested";
static const char NOTE_REVISION_UNKNOWN[] = "revision byte reports an unknown revision";

/* The static note every F16-scaling row-shape mismatch carries (the Rust
 * core shares the wording). */
static const char NOTE_F16_SCALING_MISMATCH[] =
    "f16 scaling requires a two-byte f16be row";

/* The prerequisite's bank: the referenced page's bank policy, applied at
 * the entry's bank exactly as the Rust core does. */
OPENXCVR_INTERNAL openxcvr_range openxcvr_priv_prereq_range(
    const openxcvr_resolved_field_t *entry, const openxcvr_prerequisite_equals_t *prereq
) {
    const uint8_t bank = prereq->banked ? entry->range.bank : 0;
    return openxcvr_priv_loc_range_bank(&prereq->loc, bank);
}

/* Raw code at the prerequisite's location shape; mirrors the Rust
 * raw_bits_at extraction exactly (rule 14, ruling 3 corrected): a
 * sub-byte scalar or a non-two-byte ENUM_REF reads
 * (byte >> bit_offset) & mask with width = min(bit_width, 8) clamped
 * to 1..8; a two-byte ENUM_REF and the 16-bit kinds read their fixed
 * big- or little-endian code; U32BE/I32BE read four bytes big-endian,
 * U64LE eight bytes little-endian and U64BE eight bytes big-endian.
 * Only ASCII, BYTES, BITMAP and
 * COMPOSITE prerequisites are undecodable. A declared length shorter
 * than the kind's read is refused, never read past. */
OPENXCVR_INTERNAL int openxcvr_priv_prereq_raw(
    const openxcvr_prerequisite_equals_t *prereq, const uint8_t *bytes, uint64_t *raw
) {
    const uint16_t len = prereq->loc.len;
    switch (prereq->kind) {
    case OPENXCVR_FIELD_BOOL:
    case OPENXCVR_FIELD_U2:
    case OPENXCVR_FIELD_U3:
    case OPENXCVR_FIELD_U4:
    case OPENXCVR_FIELD_U5:
    case OPENXCVR_FIELD_U6:
    case OPENXCVR_FIELD_U7:
    case OPENXCVR_FIELD_U8:
    case OPENXCVR_FIELD_I8:
        if (len < 1 || prereq->bit_offset >= 8) {
            return 0;
        }
        *raw = extract_subbyte(bytes[0], prereq->bit_offset, prereq->bit_width);
        return 1;
    case OPENXCVR_FIELD_ENUM_REF:
        /* Two-byte enum refs carry a big-endian code (SFF-8472 format_id
         * style); the supplied pointer covers the declared length. A
         * non-two-byte enum ref is a sub-byte scalar exactly as Rust
         * raw_bits_at reads it: shifted and masked, never the raw byte. */
        if (len == 2) {
            if (prereq->bit_offset >= 16) {
                return 0;
            }
            *raw = openxcvr_priv_read_u16be(bytes);
            return 1;
        }
        if (len < 1 || prereq->bit_offset >= 8) {
            return 0;
        }
        *raw = extract_subbyte(bytes[0], prereq->bit_offset, prereq->bit_width);
        return 1;
    case OPENXCVR_FIELD_U16BE:
    case OPENXCVR_FIELD_F16BE:
    case OPENXCVR_FIELD_X16BE:
    case OPENXCVR_FIELD_I16BE:
    case OPENXCVR_FIELD_U16LE:
        /* The declared length must cover the two-byte read; a short
         * location (a malformed hand-built entry — the generator always
         * emits len 2 for 16-bit kinds) is refused, never read past. */
        if (len < 2 || prereq->bit_offset >= 16) {
            return 0;
        }
        *raw = (prereq->kind == OPENXCVR_FIELD_U16LE)
            ? openxcvr_priv_read_u16le(bytes)
            : openxcvr_priv_read_u16be(bytes);
        return 1;
    case OPENXCVR_FIELD_U32BE:
    case OPENXCVR_FIELD_I32BE:
        if (len < 4 || prereq->bit_offset >= 32) {
            return 0;
        }
        *raw = openxcvr_priv_read_u32be(bytes);
        return 1;
    case OPENXCVR_FIELD_U64LE:
        if (len < 8 || prereq->bit_offset >= 64) {
            return 0;
        }
        *raw = read_u64le(bytes);
        return 1;
    case OPENXCVR_FIELD_U64BE:
        if (len < 8 || prereq->bit_offset >= 64) {
            return 0;
        }
        *raw = read_u64be(bytes);
        return 1;
    default:
        return 0;
    }
}

/* Whether one acquisition assertion covers the entry: same selector
 * coordinates and a data range covering the row's own bytes. The C view
 * carries no generation/epoch stamps; the assertion's stamps are
 * caller-asserted and matched against nothing here. */
static int evidence_covers(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_prerequisite_equals_t *prereq,
    const openxcvr_selector_acquisition_t *evidence
) {
    const openxcvr_range selector = openxcvr_priv_prereq_range(entry, prereq);
    const openxcvr_range row = entry->range;
    return evidence->address == selector.address
        && evidence->bank == selector.bank
        && evidence->page == selector.page
        && (uint32_t)evidence->selector_offset == (uint32_t)selector.offset
        && evidence->data_range.address == row.address
        && evidence->data_range.bank == row.bank
        && evidence->data_range.page == row.page
        && (uint32_t)evidence->data_range.offset <= (uint32_t)row.offset
        && (uint32_t)evidence->data_range.offset + evidence->data_range.len
        >= (uint32_t)row.offset + row.len;
}

/* Reported-revision admission: the CMIS revision byte must be supplied and
 * name exactly the entry's revision. 1 (with *out set) on refusal. */
static int cmis_revision_refusal(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    openxcvr_observation_t *out
) {
    if (entry->family != OPENXCVR_SPEC_CMIS) {
        return 0;
    }
    const openxcvr_catalog_row_t *row = openxcvr_priv_find_row(
        &openxcvr_cmis_catalog,
        openxcvr_cmis_family_metadata.revision_gate.page_id,
        openxcvr_cmis_family_metadata.revision_gate.field_name,
        entry->revision_major, entry->revision_minor
    );
    if (row == NULL) {
        /* No revision row is a catalog defect: fail closed. */
        set_state(out, entry, OPENXCVR_OBS_INVALID);
        out->note = "CMIS revision field not in catalog";
        return 1;
    }
    uint8_t bytes[1];
    if (!openxcvr_priv_supplied_fragmented_bytes(
            ranges, count, openxcvr_priv_row_range_bank0(row), bytes, sizeof(bytes))) {
        set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
        out->note = NOTE_REVISION_MISSING;
        return 1;
    }
    if (!openxcvr_priv_cmis_revision_admits(
            bytes[0], entry->revision_major, entry->revision_minor)) {
        set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_REVISION);
        out->note = openxcvr_priv_cmis_revision_known(bytes[0])
            ? NOTE_REVISION_OTHER
            : NOTE_REVISION_UNKNOWN;
        return 1;
    }
    return 0;
}

/* Presence admission. 1 (with *out set) on refusal. */
static int presence_refusal(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    const openxcvr_acquisition_context_t *ctx,
    openxcvr_observation_t *out
) {
    const openxcvr_catalog_row_t *row = entry->row;
    switch (row->presence_kind) {
    case OPENXCVR_PRESENCE_UNCONDITIONAL:
        return 0;
    case OPENXCVR_PRESENCE_UNSUPPORTED:
        set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_FIELD);
        out->note = row->presence_expr;
        return 1;
    case OPENXCVR_PRESENCE_EQUALS:
        break;
    }
    const openxcvr_prerequisite_equals_t *prereq = &row->presence_equals;
    if (prereq->has_content_switch) {
        /* Content-multiplexed row: missing evidence comes first, before
         * the selector value is compared (the all-rows-NotSupplied
         * contract for a context-free decode). */
        size_t matching = 0;
        size_t contradictions = 0;
        if (ctx != NULL) {
            for (size_t i = 0; i < ctx->count; ++i) {
                if (!evidence_covers(entry, prereq, &ctx->acquisitions[i])) {
                    continue;
                }
                matching++;
            }
        }
        if (matching == 0) {
            set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
            out->note = NOTE_SELECTOR_EVIDENCE_MISSING;
            return 1;
        }
        /* Cross-check every matching assertion against the snapshot's own
         * selector byte; a disagreeing assertion is a contradiction,
         * never ignored in favour of another record. */
        const openxcvr_range selector = openxcvr_priv_prereq_range(entry, prereq);
        uint8_t bytes[256];
        if (!openxcvr_priv_supplied_fragmented_bytes(ranges, count, selector, bytes, sizeof(bytes))) {
            set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
            return 1;
        }
        uint64_t raw = 0;
        uint8_t snapshot_value = 0;
        if (!openxcvr_priv_prereq_raw(prereq, bytes, &raw)) {
            set_state(out, entry, OPENXCVR_OBS_INVALID);
            out->note = "selector byte could not be decoded";
            return 1;
        }
        snapshot_value = (uint8_t)raw;
        if (ctx != NULL) {
            for (size_t i = 0; i < ctx->count; ++i) {
                if (evidence_covers(entry, prereq, &ctx->acquisitions[i])
                    && ctx->acquisitions[i].selector_value != snapshot_value) {
                    contradictions++;
                }
            }
        }
        if (contradictions > 0) {
            set_state(out, entry, OPENXCVR_OBS_INVALID);
            out->note = NOTE_SELECTOR_EVIDENCE_CONTRADICTS;
            return 1;
        }
        /* The snapshot selector byte (asserted stable) must select this
         * row's view: 00h, reserved, custom and other standard views are
         * all Invalid with no value. */
        if ((uint64_t)snapshot_value != prereq->expected) {
            set_state(out, entry, OPENXCVR_OBS_INVALID);
            out->note = NOTE_VIEW_NOT_SELECTED;
            return 1;
        }
        return 0;
    }
    /* Plain prerequisite: the referenced bytes decide, no evidence. */
    const openxcvr_range prereq_loc = openxcvr_priv_prereq_range(entry, prereq);
    uint8_t bytes[256];
    if (!openxcvr_priv_supplied_fragmented_bytes(ranges, count, prereq_loc, bytes, sizeof(bytes))) {
        set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
        return 1;
    }
    uint64_t raw = 0;
    if (!openxcvr_priv_prereq_raw(prereq, bytes, &raw)) {
        set_state(out, entry, OPENXCVR_OBS_INVALID);
        out->note = "presence prerequisite could not be decoded";
        return 1;
    }
    if (raw != prereq->expected) {
        set_state(out, entry, OPENXCVR_OBS_INVALID);
        out->note = NOTE_PREREQ_NOT_SATISFIED;
        return 1;
    }
    return 0;
}

/* ─── single-field decode ───────────────────────────────────────────────── */

static void set_scaled_internal(
    openxcvr_observation_t *out, const openxcvr_resolved_field_t *entry,
    uint64_t raw, const openxcvr_scaled_lsb_t *lsb
) {
    set_state(out, entry, OPENXCVR_OBS_VALID);
    out->has_value = 1;
    out->value.is_scaled = 1;
    out->value.value =
        openxcvr_priv_raw_magnitude(entry, raw, lsb) * openxcvr_priv_scaled_lsb(lsb);
    out->value.unit = lsb->unit;
    out->note = lsb->note;
}

/* Family-agnostic single-field decode with acquisition context (the
 * previous body of openxcvr_observe_field plus Stage 1 admission). */
static openxcvr_status decode_field_entry(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    const openxcvr_observe_options_t *options,
    const openxcvr_acquisition_context_t *ctx,
    openxcvr_observation_t *out
) {
    if (cmis_revision_refusal(entry, ranges, count, out)) {
        return OPENXCVR_OK;
    }
    if (presence_refusal(entry, ranges, count, ctx, out)) {
        return OPENXCVR_OK;
    }
    const int authorize = options != NULL && options->authorize_clear_on_read != 0;
    if ((entry->row->read_effect_mask & OPENXCVR_READ_EFFECT_CLEAR_ON_READ) != 0 && !authorize) {
        set_state(out, entry, OPENXCVR_OBS_CLEAR_ON_READ_REFUSED);
        return OPENXCVR_OK;
    }
    uint8_t bytes[256];
    if (!openxcvr_priv_supplied_fragmented_bytes(ranges, count, entry->range, bytes, sizeof(bytes))) {
        set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
        return OPENXCVR_OK;
    }
    uint64_t raw = 0;
    if (!extract_raw(entry, bytes, entry->range.len, &raw)) {
        set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_FIELD);
        return OPENXCVR_OK;
    }
    const openxcvr_scaling_t *scaling = &entry->row->scaling;
    switch (scaling->kind) {
    case OPENXCVR_SCALING_NONE:
        set_state(out, entry, OPENXCVR_OBS_VALID);
        out->has_value = 1;
        out->value.is_scaled = 0;
        out->value.raw = raw;
        return OPENXCVR_OK;
    case OPENXCVR_SCALING_SCALED:
        set_scaled_internal(out, entry, raw, &scaling->scaled);
        return OPENXCVR_OK;
    case OPENXCVR_SCALING_LINEAR: {
        const int external = discriminator_is_external(entry, ranges, count);
        if (external < 0) {
            set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
            return OPENXCVR_OK;
        }
        if (!external) {
            set_scaled_internal(out, entry, raw, &scaling->scaled);
            return OPENXCVR_OK;
        }
        double slope = 0.0;
        double offset = 0.0;
        if (!external_linear_bytes(entry, ranges, count, &slope, &offset)) {
            set_state(out, entry, OPENXCVR_OBS_UNCALIBRATED);
            return OPENXCVR_OK;
        }
        /* Calibrated result stays in internal LSB units, then scales. */
        const double calibrated =
            slope * openxcvr_priv_raw_magnitude(entry, raw, &scaling->scaled) + offset;
        set_state(out, entry, OPENXCVR_OBS_VALID);
        out->has_value = 1;
        out->value.is_scaled = 1;
        out->value.value = calibrated * openxcvr_priv_scaled_lsb(&scaling->scaled);
        out->value.unit = scaling->scaled.unit;
        return OPENXCVR_OK;
    }
    case OPENXCVR_SCALING_POLYNOMIAL: {
        const int external = discriminator_is_external(entry, ranges, count);
        if (external < 0) {
            set_state(out, entry, OPENXCVR_OBS_NOT_SUPPLIED);
            return OPENXCVR_OK;
        }
        if (!external) {
            set_scaled_internal(out, entry, raw, &scaling->scaled);
            return OPENXCVR_OK;
        }
        double coefficients[5] = {0.0, 0.0, 0.0, 0.0, 0.0};
        if (!external_poly_bytes(entry, ranges, count, coefficients)) {
            set_state(out, entry, OPENXCVR_OBS_UNCALIBRATED);
            return OPENXCVR_OK;
        }
        /* coefficients[i] is the degree-i term; the result is in internal
         * LSB units. */
        const double r = (double)raw;
        const double poly = coefficients[4] * r * r * r * r + coefficients[3] * r * r * r
            + coefficients[2] * r * r + coefficients[1] * r + coefficients[0];
        const double scaled = poly * openxcvr_priv_scaled_lsb(&scaling->scaled);
        if (!isfinite(scaled)) {
            set_state(out, entry, OPENXCVR_OBS_INVALID);
            return OPENXCVR_OK;
        }
        set_state(out, entry, OPENXCVR_OBS_VALID);
        out->has_value = 1;
        out->value.is_scaled = 1;
        out->value.value = scaled;
        out->value.unit = scaling->scaled.unit;
        return OPENXCVR_OK;
    }
    case OPENXCVR_SCALING_F16:
        /* F16 scaling is meaningful only on a two-byte f16be row whose
         * raw code is the 16-bit F16 code - never a narrowed
         * reinterpretation of an arbitrary u64. Any other shape is a
         * row/catalog mismatch stated as UNSUPPORTED_FIELD. The 16-bit
         * code rides along in value.raw (see observation.h). */
        /* Parity: this arm checks the resolved range length where Rust
         * checks the row length; they agree for every resolver-produced
         * entry (catalog resolve sets range.len = row->len; the planner
         * rejects a mismatch). */
        if (entry->row->kind != OPENXCVR_FIELD_F16BE || entry->range.len != 2 || raw > 0xFFFF) {
            set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_FIELD);
            out->note = NOTE_F16_SCALING_MISMATCH;
            return OPENXCVR_OK;
        }
        set_state(out, entry, OPENXCVR_OBS_VALID);
        out->has_value = 1;
        out->value.is_scaled = 1;
        out->value.value = openxcvr_cmis_f16_to_double((uint16_t)raw);
        out->value.unit = scaling->scaled.unit;
        out->value.raw = raw;
        return OPENXCVR_OK;
    case OPENXCVR_SCALING_OTHER:
        /* Packed BCD is an unscaled wire code, not a decimal quantity. */
        if (scaling->other_kind != NULL && strcmp(scaling->other_kind, "bcd") == 0
            && entry->row->kind == OPENXCVR_FIELD_U8 && entry->row->len == 1
            && entry->row->bit_width == 8 && entry->row->bit_offset == 0
            && entry->bit_offset == 0 && raw <= UINT8_MAX) {
            set_state(out, entry, OPENXCVR_OBS_VALID);
            out->has_value = 1;
            out->value.raw = raw;
            return OPENXCVR_OK;
        }
        set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_FIELD);
        out->note = scaling->other_kind;
        return OPENXCVR_OK;
    default:
        set_state(out, entry, OPENXCVR_OBS_UNSUPPORTED_FIELD);
        out->note = scaling->other_kind;
        return OPENXCVR_OK;
    }
}

openxcvr_status openxcvr_observe_field_ctx(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    const openxcvr_observe_options_t *options,
    const openxcvr_acquisition_context_t *ctx,
    openxcvr_observation_t *out
) {
    if (entry == NULL || entry->row == NULL || ranges == NULL || out == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    /* A context that claims acquisitions but supplies none would be
     * dereferenced during presence admission: refuse it here. */
    if (ctx != NULL && ctx->count > 0 && ctx->acquisitions == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    openxcvr_status status = openxcvr_priv_validate_view(ranges, count);
    if (status != OPENXCVR_OK) {
        return status;
    }
    /* The same family rules as openxcvr_observe_basic, so the generic
     * field path cannot bypass them. */
    if (sff_compliance_refusal(entry, ranges, count, out)) {
        return OPENXCVR_OK;
    }
    status = decode_field_entry(entry, ranges, count, options, ctx, out);
    if (status != OPENXCVR_OK) {
        return status;
    }
    apply_bias_advertisement(entry, ranges, count, out);
    return OPENXCVR_OK;
}

openxcvr_status openxcvr_observe_field(
    const openxcvr_resolved_field_t *entry,
    const openxcvr_range_observation *ranges, size_t count,
    const openxcvr_observe_options_t *options,
    openxcvr_observation_t *out
) {
    return openxcvr_observe_field_ctx(entry, ranges, count, options, NULL, out);
}
