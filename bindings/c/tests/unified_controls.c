#include <openxcvr/unified.h>
#include <assert.h>
#include <stdio.h>
#include <string.h>

typedef struct { uint8_t address, page, bank, offset, value; } cell;
typedef struct { const cell *cells; size_t count; unsigned writes; } module;
#define COUNT(array) (sizeof(array) / sizeof(*(array)))

static int32_t read_memory(void *ctx, uint8_t address, uint8_t page, uint8_t bank,
                           uint8_t offset, uint8_t *out, size_t len) {
    const module *m = ctx;
    bool found = false;
    memset(out, 0, len);
    for (size_t i = 0; i < m->count; i++) {
        const cell *c = &m->cells[i];
        if (c->address == address && c->page == page && c->bank == bank) {
            found = true;
            if (c->offset >= offset && (size_t)(c->offset - offset) < len)
                out[c->offset - offset] = c->value;
        }
    }
    return found ? 0 : -1;
}

static int32_t forbidden_write(void *ctx, uint8_t a, uint8_t p, uint8_t b,
                               uint8_t o, const uint8_t *data, size_t len) {
    (void)a; (void)p; (void)b; (void)o; (void)data; (void)len;
    ((module *)ctx)->writes++;
    return -1;
}

static void golden(const char *root, const char *family, const char *name,
                   char *json, size_t len) {
    char path[4096], want[4096];
    int size = snprintf(path, sizeof(path), "%s/tests/golden/unified/%s/control.%s.json", root, family, name);
    assert(size > 0 && (size_t)size < sizeof(path));
    FILE *f = fopen(path, "rb");
    assert(f);
    size_t n = fread(want, 1, sizeof(want), f);
    assert(feof(f));
    fclose(f);
    if (n != len || memcmp(want, json, len) != 0) {
        fprintf(stderr, "%s: got %.*s, want %.*s\n", path, (int)len, json, (int)n, want);
        assert(false);
    }
    openxcvr_unified_string_free(json);
}

static void check(openxcvr_unified_control_plan *plan, const openxcvr_unified_bytes *readback,
                  size_t count, bool expected) {
    bool ok = !expected;
    assert(openxcvr_unified_control_plan_check(plan, readback, count, &ok, NULL) == 0);
    assert(ok == expected);
}

/* The callback-free pure route uses the same steps as other supplied reads.
 * Wrong finish/supply must not consume the outstanding request or plan. */
static void supplied_control(const openxcvr_unified_xcvr *h, module *m) {
    openxcvr_unified_step *step = NULL;
    openxcvr_unified_control_plan *plan = NULL;
    assert(openxcvr_unified_begin_control(h, OPENXCVR_UNIFIED_CONCEPT_SOFTWARE_RESET_CONTROL,
                                         0, 0, &step, NULL) == 0);
    openxcvr_unified_step *bad_step = NULL;
    assert(openxcvr_unified_begin_control(h, OPENXCVR_UNIFIED_CONCEPT_LOW_POWER_CONTROL,
                                         0, 2, &bad_step, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
    assert(bad_step == NULL);
    assert(openxcvr_unified_begin_control(h, OPENXCVR_UNIFIED_CONCEPT_LOW_POWER_CONTROL,
                                         0, 255, &bad_step, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
    assert(bad_step == NULL);
    assert(openxcvr_unified_finish_control(step, &plan, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
    assert(plan == NULL);
    char *json = NULL;
    size_t len = 0;
    assert(openxcvr_unified_finish_json(step, &json, &len, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
    bool done = false;
    while (!done) {
        openxcvr_unified_read_request r = {.size = sizeof(r)};
        assert(openxcvr_unified_step_next(step, &r, &done, NULL) == 0);
        if (!done) {
            uint8_t bytes[256];
            assert(r.len > 0 && r.len <= sizeof(bytes));
            assert(openxcvr_unified_step_supply(step, bytes, 0, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
            assert(read_memory(m, r.slave_addr, r.page, r.bank, r.offset, bytes, r.len) == 0);
            assert(openxcvr_unified_step_supply(step, bytes, r.len, NULL) == 0);
        }
    }
    assert(openxcvr_unified_finish_control(step, &plan, NULL) == 0);
    openxcvr_unified_control_plan *twice = NULL;
    assert(openxcvr_unified_finish_control(step, &twice, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
    assert(twice == NULL);
    openxcvr_unified_step_free(step);
    const uint8_t power = 0x40, ready = 6;
    const openxcvr_unified_bytes readback[] = {{&power, 1}, {&ready, 1}};
    check(plan, readback, COUNT(readback), true);
    openxcvr_unified_control_plan_free(plan);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const cell cmis[] = {{0x50,0,0,0,0x18}, {0x50,0,0,1,0x53}, {0x50,0,0,3,6}, {0x50,0,0,26,0x70},
                         {0x50,1,0,142,1}, {0x50,1,0,155,2}, {0x50,0x10,0,130,5}, {0x50,0x10,1,130,8}};
    const cell qsfp[] = {{0x50,0,0,0,0x11}, {0x50,0,0,1,0x0a}, {0x50,0,0,86,0xa5}, {0x50,0,0,93,3},
                         {0x50,0,0,195,0x10}, {0x50,0,0,221,1}};
    const cell sfp[] = {{0x50,0,0,0,3}, {0xa0,0,0,92,0x40}, {0xa0,0,0,93,0x40}, {0xa0,0,0,94,0x0a}, {0xa2,0,0,110,0x98}};
    const struct {
        const char *name;
        const cell *cells;
        size_t count;
        size_t lengths[3];
        uint8_t before[3][2], after[3][2];
    } fixtures[] = {
        {"cmis", cmis, COUNT(cmis), {2,1,2}, {{5,8},{0x70},{0x70,6}}, {{255,255},{0x60},{0x40,6}}},
        {"sff-8636", qsfp, COUNT(qsfp), {1,1,1}, {{0xa5},{3},{3}}, {{0xa7},{1},{0}}},
        {"sff-8472", sfp, COUNT(sfp), {1,0,0}, {{0x98},{0},{0}}, {{0xd8},{0},{0}}},
    };
    const char *names[] = {"tx_disable", "low_power", "reset"};
    const openxcvr_unified_concept concepts[] = {OPENXCVR_UNIFIED_CONCEPT_TX_DISABLE_CONTROL,
        OPENXCVR_UNIFIED_CONCEPT_LOW_POWER_CONTROL, OPENXCVR_UNIFIED_CONCEPT_SOFTWARE_RESET_CONTROL};
    for (size_t i = 0; i < COUNT(fixtures); i++) {
        module m = {fixtures[i].cells, fixtures[i].count, 0};
        const openxcvr_unified_transport transport = {sizeof(transport), &m, read_memory, forbidden_write};
        openxcvr_unified_xcvr *h = NULL;
        assert(openxcvr_unified_open_transport(&transport, NULL, &h, NULL) == 0);
        for (size_t j = 0; j < COUNT(names); j++) {
            openxcvr_unified_control_plan *plan = NULL;
            openxcvr_unified_error *err = NULL;
            char *json = NULL;
            size_t len = 0, count = fixtures[i].lengths[j];
            int32_t status = openxcvr_unified_plan_control(h, concepts[j], i == 1 && j == 0 ? 2 : 0,
                                                          j == 0 ? 1 : 0, &plan, &err);
            if (count == 0) {
                assert(status == OPENXCVR_UNIFIED_ERROR_KIND_UNSUPPORTED && plan == NULL && err != NULL);
                assert(openxcvr_unified_error_to_json(err, &json, &len) == 0);
                openxcvr_unified_error_free(err);
            } else {
                assert(status == 0 && plan != NULL && err == NULL);
                assert(openxcvr_unified_control_plan_to_json(plan, &json, &len) == 0);
                openxcvr_unified_bytes before[] = {{&fixtures[i].before[j][0], 1}, {&fixtures[i].before[j][1], 1}};
                openxcvr_unified_bytes after[] = {{&fixtures[i].after[j][0], 1}, {&fixtures[i].after[j][1], 1}, {NULL, 0}};
                check(plan, after, count, true);
                check(plan, before, count, false);
                check(plan, NULL, 0, false);
                check(plan, after, count + 1, false);
                after[0].len = 2;
                check(plan, after, count, false);
                openxcvr_unified_control_plan_free(plan);
            }
            golden(argv[1], fixtures[i].name, names[j], json, len);
        }
        if (i == 0) supplied_control(h, &m);
        openxcvr_unified_control_plan *not_a_plan = NULL;
        assert(openxcvr_unified_plan_control(h, OPENXCVR_UNIFIED_CONCEPT_STAGED_APPLICATION_CODE,
                                             0, 0, &not_a_plan, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        assert(not_a_plan == NULL);
        assert(openxcvr_unified_plan_control(h, OPENXCVR_UNIFIED_CONCEPT_LOW_POWER_CONTROL,
                                             0, 2, &not_a_plan, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        assert(not_a_plan == NULL);
        assert(openxcvr_unified_plan_control(h, OPENXCVR_UNIFIED_CONCEPT_LOW_POWER_CONTROL,
                                             0, 255, &not_a_plan, NULL) == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST);
        assert(not_a_plan == NULL);
        openxcvr_unified_control_plan *satisfied = NULL;
        if (i == 1) assert(openxcvr_unified_plan_control(h, concepts[0], 1, 1, &satisfied, NULL) == 0);
        openxcvr_unified_close(h);
        if (satisfied != NULL) {
            openxcvr_unified_bytes unchanged = {&fixtures[i].before[0][0], 1};
            check(satisfied, &unchanged, 1, false);
            openxcvr_unified_control_plan_free(satisfied);
        }
        assert(m.writes == 0);
    }
}
