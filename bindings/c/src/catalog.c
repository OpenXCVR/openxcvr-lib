/* Field-catalog resolution over the generated per-family tables.
 * Mirrors openxcvr_core::field_catalog::resolve and openxcvr::catalog. */
#include "openxcvr/catalog.h"

#include <stdlib.h>
#include <string.h>

extern const openxcvr_family_catalog_t openxcvr_cmis_catalog;
extern const openxcvr_family_catalog_t openxcvr_sff8636_catalog;
extern const openxcvr_family_catalog_t openxcvr_sff8472_catalog;

const openxcvr_family_catalog_t *openxcvr_catalog_table(openxcvr_spec_kind_t family) {
    switch (family) {
    case OPENXCVR_SPEC_SFF8472:
        return &openxcvr_sff8472_catalog;
    case OPENXCVR_SPEC_SFF8636:
        return &openxcvr_sff8636_catalog;
    case OPENXCVR_SPEC_CMIS:
        return &openxcvr_cmis_catalog;
    default:
        return NULL;
    }
}

/* Schema-generated exceptions to the dense physical dimensions. Use row
 * identity rather than pointer identity so a copied row projects identically. */
struct revision_bound { int present; uint8_t major, minor; };
static const struct {
    openxcvr_spec_kind_t family;
    const char *page_id, *name;
    struct revision_bound since, until;
    uint16_t first, last;
} reserved_instances[] = {
#include "catalog/cmis_instances.inc"
#include "catalog/sff8636_instances.inc"
#include "catalog/sff8472_instances.inc"
};

static int same_bound(struct revision_bound bound, int present, uint8_t major, uint8_t minor) {
    return bound.present == present && (!present || (bound.major == major && bound.minor == minor));
}

int openxcvr_catalog_has_instance(openxcvr_spec_kind_t family,
    const openxcvr_catalog_row_t *row, uint16_t index) {
    if (row == NULL || !row->has_instances || index < row->instances.first
        || index > row->instances.last) {
        return 0;
    }
    for (size_t i = 0; i < sizeof(reserved_instances) / sizeof(reserved_instances[0]); ++i) {
        if (family == reserved_instances[i].family
            && index >= reserved_instances[i].first && index <= reserved_instances[i].last
            && row->name != NULL && row->page_id != NULL
            && strcmp(row->name, reserved_instances[i].name) == 0
            && strcmp(row->page_id, reserved_instances[i].page_id) == 0
            && same_bound(reserved_instances[i].since, row->has_since, row->since_major, row->since_minor)
            && same_bound(reserved_instances[i].until, row->has_until, row->until_major, row->until_minor)) {
            return 0;
        }
    }
    return 1;
}

/* Shared by size query and fill, so short buffers never get partial writes. */
static uint16_t selection_last(const openxcvr_catalog_row_t *row,
    const openxcvr_field_query_t *query) {
    return query->lane == OPENXCVR_LANE_UP_TO && query->lane_arg < row->instances.last
        ? query->lane_arg : row->instances.last;
}

/* Same glob dialect as the Rust surface: '*' and '?' only. */
static int glob_match(const char *pattern, const char *name) {
    const char *star_tail = NULL;
    const char *retry_name = NULL;
    while (*name != '\0') {
        if (*pattern == '*') {
            star_tail = ++pattern;
            retry_name = name;
        } else if (*pattern == '?' || *pattern == *name) {
            ++pattern;
            ++name;
        } else if (star_tail != NULL) {
            /* Retry only the latest '*', extending its match by one byte. */
            pattern = star_tail;
            name = ++retry_name;
        } else {
            return 0;
        }
    }
    while (*pattern == '*') {
        ++pattern;
    }
    return *pattern == '\0';
}

static int row_applicable(const openxcvr_catalog_row_t *row, uint8_t major, uint8_t minor) {
    if (row->has_since && (major < row->since_major || (major == row->since_major && minor < row->since_minor))) {
        return 0;
    }
    if (row->has_until && (major > row->until_major || (major == row->until_major && minor >= row->until_minor))) {
        return 0;
    }
    return 1;
}

static int page_matches(const openxcvr_catalog_row_t *row, const char *page) {
    if (page == NULL) {
        return 1;
    }
    return strcmp(page, row->page_id) == 0 || strcmp(page, row->page_label) == 0;
}

/* Order by page id and offset, with name as the deduplication tie-breaker. */
static int compare_candidates(const void *left, const void *right) {
    const openxcvr_catalog_row_t *a = *(const openxcvr_catalog_row_t *const *)left;
    const openxcvr_catalog_row_t *b = *(const openxcvr_catalog_row_t *const *)right;
    int by_page = strcmp(a->page_id, b->page_id);
    if (by_page != 0) {
        return by_page;
    }
    if (a->offset != b->offset) {
        return a->offset < b->offset ? -1 : 1;
    }
    return strcmp(a->name, b->name);
}

openxcvr_status openxcvr_catalog_resolve(
    openxcvr_spec_kind_t family,
    uint8_t revision_major, uint8_t revision_minor,
    const openxcvr_field_query_t *query,
    openxcvr_resolved_field_t *out, size_t capacity, size_t *count
) {
    if (query == NULL || count == NULL || query->pattern == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    if ((out == NULL && capacity != 0)) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    switch (query->lane) {
    case OPENXCVR_LANE_UNSPECIFIED:
    case OPENXCVR_LANE_ALL:
    case OPENXCVR_LANE_ONE:
    case OPENXCVR_LANE_UP_TO:
        break;
    default:
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    const openxcvr_family_catalog_t *table = openxcvr_catalog_table(family);
    if (table == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    int supported = 0;
    for (size_t i = 0; i < table->supported_rev_count; ++i) {
        if (table->supported_revs[i].major == revision_major
            && table->supported_revs[i].minor == revision_minor) {
            supported = 1;
            break;
        }
    }
    if (!supported) {
        return OPENXCVR_ERR_UNSUPPORTED_REVISION;
    }
    if (table->row_count == 0) {
        return OPENXCVR_ERR_NO_MATCH;
    }

    const int is_glob = strchr(query->pattern, '*') != NULL || strchr(query->pattern, '?') != NULL;
    const openxcvr_catalog_row_t **matched =
        malloc(table->row_count * sizeof(*matched));
    if (matched == NULL) {
        return OPENXCVR_ERR_INVALID_ARGUMENT;
    }
    size_t matched_count = 0;
    for (size_t i = 0; i < table->row_count; ++i) {
        const openxcvr_catalog_row_t *row = &table->rows[i];
        if (!row_applicable(row, revision_major, revision_minor)) {
            continue;
        }
        if (!page_matches(row, query->page)) {
            continue;
        }
        const int name_matches = is_glob
            ? glob_match(query->pattern, row->name)
            : strcmp(query->pattern, row->name) == 0;
        if (name_matches) {
            matched[matched_count++] = row;
        }
    }
    if (matched_count == 0) {
        free(matched);
        return OPENXCVR_ERR_NO_MATCH;
    }
    if (!is_glob && matched_count > 1) {
        free(matched);
        return OPENXCVR_ERR_AMBIGUOUS;
    }
    qsort(matched, matched_count, sizeof(*matched), compare_candidates);
    size_t unique_count = 1;
    for (size_t i = 1; i < matched_count; ++i) {
        if (compare_candidates(&matched[unique_count - 1], &matched[i]) != 0) {
            matched[unique_count++] = matched[i];
        }
    }
    matched_count = unique_count;

    /* Count the entries every matched row expands to. */
    size_t total = 0;
    for (size_t i = 0; i < matched_count; ++i) {
        const openxcvr_catalog_row_t *row = matched[i];
        if (!row->has_instances) {
            if (query->lane != OPENXCVR_LANE_UNSPECIFIED) {
                free(matched);
                return OPENXCVR_ERR_OUT_OF_RANGE;
            }
            total += 1;
        } else if (query->lane == OPENXCVR_LANE_UNSPECIFIED) {
            total += 1;
        } else if (query->lane == OPENXCVR_LANE_ONE) {
            if (!openxcvr_catalog_has_instance(family, row, query->lane_arg)) {
                free(matched);
                return OPENXCVR_ERR_OUT_OF_RANGE;
            }
            total += 1;
        } else if (query->lane != OPENXCVR_LANE_UP_TO || query->lane_arg != 0) {
            const uint16_t last = selection_last(row, query);
            for (uint32_t lane = row->instances.first; lane <= last; ++lane) {
                total += openxcvr_catalog_has_instance(family, row, (uint16_t)lane);
            }
        }
    }
    *count = total;
    if (out == NULL) {
        free(matched);
        return OPENXCVR_OK;
    }
    if (capacity < total) {
        free(matched);
        return OPENXCVR_ERR_SHORT_BUFFER;
    }

    size_t written = 0;
    for (size_t i = 0; i < matched_count; ++i) {
        const openxcvr_catalog_row_t *row = matched[i];
        uint16_t first = row->has_instances ? row->instances.first : 0;
        uint16_t last = selection_last(row, query);
        if (!row->has_instances) {
            out[written++] = (openxcvr_resolved_field_t){
                row,
                {row->address, row->banked ? query->bank : 0, row->page, (uint8_t)row->offset, row->len},
                0,
                0,
                row->bit_offset,
                family,
                revision_major,
                revision_minor,
            };
            continue;
        }
        if (query->lane == OPENXCVR_LANE_UP_TO && query->lane_arg == 0) {
            continue;
        }
        if (query->lane == OPENXCVR_LANE_ONE) {
            first = query->lane_arg;
            last = query->lane_arg;
        }
        if (query->lane == OPENXCVR_LANE_UNSPECIFIED) {
            /* The field as a whole: one entry at the base instance. */
            out[written++] = (openxcvr_resolved_field_t){
                row,
                {row->address, row->banked ? query->bank : 0, row->page, (uint8_t)row->instances.offsets[0], row->len},
                0,
                0,
                row->instances.bit_offsets[0],
                family,
                revision_major,
                revision_minor,
            };
            continue;
        }
        for (uint32_t lane = first; lane <= last; ++lane) {
            if (!openxcvr_catalog_has_instance(family, row, (uint16_t)lane)) {
                continue;
            }
            size_t slot = lane - row->instances.first;
            if (slot >= row->instances.count) {
                free(matched);
                return OPENXCVR_ERR_INVALID_ARGUMENT;
            }
            out[written++] = (openxcvr_resolved_field_t){
                row,
                {row->address, row->banked ? query->bank : 0, row->page, (uint8_t)row->instances.offsets[slot], row->len},
                (uint16_t)lane,
                1,
                row->instances.bit_offsets[slot],
                family,
                revision_major,
                revision_minor,
            };
        }
    }
    free(matched);
    return OPENXCVR_OK;
}
