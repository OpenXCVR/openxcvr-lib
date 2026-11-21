/* Unified golden parity (spec §9): open every capture under tests/fixtures
 * through the C ABI and compare canonical JSON serialized from the returned
 * TYPED identity (or the typed open error) with the golden written by the Rust
 * core (tools/regen-unified-goldens.sh; see tests/golden/unified/README.md).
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
#include <openxcvr/unified.h>
#include <assert.h>
#include <dirent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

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
    DIR *dir;
    struct dirent *entry;
    char **stems = NULL;
    size_t n = 0;
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s", root, family->name) > 0);
    dir = opendir(path);
    assert(dir);
    while ((entry = readdir(dir)) != NULL) {
        const char *name = entry->d_name;
        size_t suffix = 0;
        if (ends_with(name, ".lower.bin")) { suffix = strlen(".lower.bin"); }
        else if (ends_with(name, ".a0h.bin")) { suffix = strlen(".a0h.bin"); }
        if (suffix == 0) { continue; }
        stems = realloc(stems, (n + 1) * sizeof(*stems));
        assert(stems);
        stems[n++] = copy_stem(name, suffix);
    }
    closedir(dir);
    assert(n > 0);
    qsort(stems, n, sizeof(*stems), compare_stems);
    *count = n;
    return stems;
}

static uint8_t *read_file(const char *path, size_t *len) {
    FILE *file = fopen(path, "rb");
    long size;
    uint8_t *data;
    assert(file);
    assert(fseek(file, 0, SEEK_END) == 0);
    size = ftell(file);
    assert(size >= 0);
    assert(fseek(file, 0, SEEK_SET) == 0);
    data = malloc(size ? (size_t)size : 1);
    assert(data);
    assert(fread(data, 1, (size_t)size, file) == (size_t)size);
    assert(fclose(file) == 0);
    *len = (size_t)size;
    return data;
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
                          unsigned long *areas, unsigned long *rejected) {
    char fixture[4096], identity_golden[4096], error_golden[4096];
    FILE *probe;
    openxcvr_unified_options options;
    openxcvr_unified_xcvr *handle = NULL;
    openxcvr_unified_error *error = NULL;
    int has_identity, has_error;
    uint8_t byte = revision_byte(root, family, stem);
    int32_t status;
    assert(snprintf(fixture, sizeof(fixture), "%s/tests/fixtures/%s/%s", root, family->name, stem) > 0);
    assert(snprintf(identity_golden, sizeof(identity_golden), "%s/tests/golden/unified/%s/%s.identity.json",
                    root, family->name, stem) > 0);
    assert(snprintf(error_golden, sizeof(error_golden), "%s/tests/golden/unified/%s/%s.open-error.json",
                    root, family->name, stem) > 0);
    probe = fopen(identity_golden, "rb");
    has_identity = probe != NULL;
    if (probe) { assert(fclose(probe) == 0); }
    probe = fopen(error_golden, "rb");
    has_error = probe != NULL;
    if (probe) { assert(fclose(probe) == 0); }
    assert(has_identity != has_error);

    /* 0x00 is a defined "unspecified compliance" code in both SFF families:
     * decoding it needs the explicit opt-in, never a silent fallback. */
    memset(&options, 0, sizeof(options));
    options.size = sizeof(options);
    options.assume_nearest_revision = (has_identity && family->is_sff && byte == 0) ? true : false;
    status = openxcvr_unified_open_path(fixture, &options, &handle, &error);
    if (has_identity) {
        struct sbuf out = {NULL, 0, 0};
        size_t golden_len = 0, text_len = 0;
        uint8_t *golden = read_file(identity_golden, &golden_len);
        openxcvr_unified_identity *identity = NULL;
        assert(status == 0);
        assert(handle != NULL && error == NULL);
        assert(openxcvr_unified_read_identity(handle, &identity, &error) == 0 && error == NULL);
        serialize_identity(&out, identity);
        text_len = out.len;
        assert(text_len == golden_len);
        assert(memcmp(out.data, golden, golden_len) == 0);
        printf("parity ok: %s/%s%s\n", family->name, stem,
               options.assume_nearest_revision ? " (assumed 0x00)" : "");
        free(out.data);
        free(golden);
        openxcvr_unified_identity_free(identity);
        openxcvr_unified_close(handle);
        (*areas)++;
        return;
    }
    {
        struct sbuf out = {NULL, 0, 0};
        size_t golden_len = 0;
        uint8_t *golden = read_file(error_golden, &golden_len);
        assert(status == OPENXCVR_UNIFIED_ERROR_KIND_UNKNOWN_REVISION);
        assert(handle == NULL && error != NULL);
        assert(error->kind == OPENXCVR_UNIFIED_ERROR_KIND_UNKNOWN_REVISION);
        serialize_error(&out, error);
        assert(out.len == golden_len);
        assert(memcmp(out.data, golden, golden_len) == 0);
        printf("parity ok: %s/%s refused (unknown_revision)\n", family->name, stem);
        free(out.data);
        free(golden);
        openxcvr_unified_error_free(error);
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

int main(int argc, char **argv) {
    unsigned long areas = 0, rejected = 0;
    size_t f, i;
    assert(argc == 2);
    check_public_count_member_width();
    for (f = 0; f < sizeof(families) / sizeof(families[0]); ++f) {
        const struct family_spec *family = &families[f];
        size_t count = 0;
        char **stems = fixture_stems(argv[1], family, &count);
        for (i = 0; i < count; ++i) {
            check_fixture(argv[1], family, stems[i], &areas, &rejected);
            free(stems[i]);
        }
        free(stems);
        printf("unified parity %s: %zu fixtures\n", family->name, count);
    }
    printf("unified parity: %lu area results, %lu refused opens\n", areas, rejected);
    return 0;
}
