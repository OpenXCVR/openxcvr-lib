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
    const char *stem, *vendor, *oui, *pn, *rev, *sn, *form;
    int family, form_code, reported, major, minor, year, month, day;
};
static const struct fixture fixtures[] = {
    {"sff-8472/finisar-ftlx8571d3bcl-mup0wb0", "FINISAR CORP.", "00:90:65", "FTLX8571D3BCL", "A", "MUP0WB0", "sfp_sff8472", 3, 2, 3, 10, 2, 2016, 1, 7},
    {"sff-8636/finisar-ftlc9551repm-100g-sr4", "FINISAR CORP", "00:90:65", "FTLC9551REPM", "A0", "XUB0AAQ", "qsfp28_sff8636", 2, 5, 7, 2, 5, 2015, 9, 26},
    {"cmis/fboss-cmis-5-3-osfp-800g-zr", "METAZR", "7C:B2:5C", "DP08SFP8-ZRB-29B", "01", "251356640", "osfp", 1, 8, 0x53, 5, 3, 2025, 3, 31}
};
/* Complete canonical shape, written from the SFP family golden and the JSON
 * contract. Hardware revision is independently supplied by the wire bytes above.
 * Date years are 2000 + YY, per schemas/unified/identity.yaml. */
static const char canonical_sfp[] =
    "{\"area\":\"identity\",\"standard\":{\"assumed\":false,\"decoded_revision\":\"10.2\",\"family\":\"sff-8472\",\"reported_revision\":3},"
    "\"values\":{\"date_code\":{\"day\":7,\"month\":1,\"year\":2016},\"form_factor\":{\"name\":\"sfp_sff8472\",\"unified\":\"sfp_sff8472\"},"
    "\"hardware_revision\":\"A\",\"part_number\":\"FTLX8571D3BCL\",\"serial_number\":\"MUP0WB0\",\"vendor_name\":\"FINISAR CORP.\",\"vendor_oui\":\"00:90:65\"}}";
static void text_is(openxcvr_unified_text value, const char *expected) {
    assert(value.data != NULL);
    assert(value.len == strlen(expected));
    assert(memcmp(value.data, expected, value.len + 1) == 0);
}
static void check(openxcvr_unified_xcvr *h, const struct fixture *f) {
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
    assert(caps->size == sizeof(*caps) && caps->version == 1 && caps->count == 12);
    assert(caps->items[1].concept == OPENXCVR_UNIFIED_CONCEPT_VENDOR_NAME && caps->items[1].supported);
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
    openxcvr_unified_capability_list_free(caps);
    openxcvr_unified_identity_free(id);
}
static size_t load(const char *path, uint8_t *out, size_t limit) {
    FILE *file = fopen(path, "rb"); size_t len;
    assert(file); len = fread(out, 1, limit, file); assert(!ferror(file));
    assert(feof(file)); assert(fclose(file) == 0); return len;
}
struct transport_ctx { uint8_t *data; size_t len; };
static int32_t read_bytes(void *ctx, uint8_t addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *buf, size_t len) {
    struct transport_ctx *t = (struct transport_ctx *)ctx;
    (void)addr;
    if (page || bank || (size_t)offset + len > t->len) { return -5; }
    memcpy(buf, t->data + offset, len); return 0;
}
static int32_t fail_read(void *ctx, uint8_t addr, uint8_t page, uint8_t bank, uint8_t offset, uint8_t *buf, size_t len) {
    (void)ctx; (void)addr; (void)page; (void)bank; (void)offset; (void)buf; (void)len; return -72;
}
int main(int argc, char **argv) {
    char path[4096]; uint8_t bytes[1024]; size_t i, len;
    openxcvr_unified_xcvr *h = NULL; openxcvr_unified_error *error = NULL;
    char *json = NULL; size_t json_len = 0;
    openxcvr_unified_transport t;
    struct transport_ctx ctx;
    assert(argc == 2);
    for (i = 0; i < sizeof(fixtures) / sizeof(fixtures[0]); ++i) {
        const struct fixture *f = &fixtures[i];
        assert(snprintf(path, sizeof(path), "%s/tests/fixtures/%s", argv[1], f->stem) > 0);
        assert(openxcvr_unified_open_path(path, NULL, &h, &error) == 0 && !error);
        check(h, f); openxcvr_unified_close(h);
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
        check(h, f); openxcvr_unified_close(h);
        ctx.data = bytes; ctx.len = len;
        t.size = sizeof(t); t.ctx = &ctx; t.read = read_bytes; t.write = NULL;
        assert(openxcvr_unified_open_transport(&t, NULL, &h, &error) == 0 && !error);
        check(h, f); openxcvr_unified_close(h);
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
    openxcvr_unified_close(NULL); openxcvr_unified_error_free(NULL);
    openxcvr_unified_identity_free(NULL); openxcvr_unified_capability_list_free(NULL); openxcvr_unified_string_free(NULL);
    puts("Unified identity: three family goldens, path/bytes/callback, canonical JSON and errors passed");
    return 0;
}
