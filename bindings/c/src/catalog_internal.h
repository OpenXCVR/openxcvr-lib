/* Private internal catalog lookup helpers shared between catalog.c and the
 * observation/planning units. Not installed as a public header. */
#ifndef OPENXCVR_CATALOG_INTERNAL_H
#define OPENXCVR_CATALOG_INTERNAL_H

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include "openxcvr/catalog.h"

#ifndef OPENXCVR_INTERNAL
#if (defined(__GNUC__) || defined(__clang__)) && !defined(_WIN32) && !defined(__CYGWIN__)
#define OPENXCVR_INTERNAL __attribute__((visibility("hidden")))
#else
#define OPENXCVR_INTERNAL
#endif
#endif

extern const openxcvr_family_catalog_t openxcvr_cmis_catalog;
extern const openxcvr_family_catalog_t openxcvr_sff8636_catalog;
extern const openxcvr_family_catalog_t openxcvr_sff8472_catalog;
extern const openxcvr_family_metadata_t openxcvr_cmis_family_metadata;
extern const openxcvr_family_metadata_t openxcvr_sff8636_family_metadata;
extern const openxcvr_family_metadata_t openxcvr_sff8472_family_metadata;

static inline const openxcvr_family_metadata_t *openxcvr_priv_family_metadata(
    openxcvr_spec_kind_t family
) {
    switch (family) {
    case OPENXCVR_SPEC_CMIS:
        return &openxcvr_cmis_family_metadata;
    case OPENXCVR_SPEC_SFF8636:
        return &openxcvr_sff8636_family_metadata;
    case OPENXCVR_SPEC_SFF8472:
        return &openxcvr_sff8472_family_metadata;
    default:
        return NULL;
    }
}

static inline int openxcvr_priv_row_applicable(
    const openxcvr_catalog_row_t *row, uint8_t major, uint8_t minor
) {
    if (row->has_since
        && (major < row->since_major
            || (major == row->since_major && minor < row->since_minor))) {
        return 0;
    }
    if (row->has_until
        && (major > row->until_major
            || (major == row->until_major && minor >= row->until_minor))) {
        return 0;
    }
    return 1;
}

static inline int openxcvr_priv_rev_supported(
    const openxcvr_family_catalog_t *table, uint8_t major, uint8_t minor
) {
    if (table == NULL) {
        return 0;
    }
    for (size_t i = 0; i < table->supported_rev_count; ++i) {
        if (table->supported_revs[i].major == major
            && table->supported_revs[i].minor == minor) {
            return 1;
        }
    }
    return 0;
}

/* Exact (page, name) row lookup in one family table at one revision. */
static inline const openxcvr_catalog_row_t *openxcvr_priv_find_row(
    const openxcvr_family_catalog_t *table, const char *page, const char *name,
    uint8_t major, uint8_t minor
) {
    if (table == NULL) {
        return NULL;
    }
    for (size_t i = 0; i < table->row_count; ++i) {
        const openxcvr_catalog_row_t *row = &table->rows[i];
        if (!openxcvr_priv_row_applicable(row, major, minor)) {
            continue;
        }
        if (strcmp(row->page_id, page) == 0 && strcmp(row->name, name) == 0) {
            return row;
        }
    }
    return NULL;
}

#endif
