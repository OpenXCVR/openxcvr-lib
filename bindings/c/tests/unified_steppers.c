/* The golden is only a comparator. Reads come from an independent page image
 * whose scripted reactions are triggered by actual writes from the stepper. */
#include <openxcvr/unified.h>
#include <assert.h>
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

struct change {
    unsigned at;
    size_t len;
    uint8_t data[256];
};

static struct change span(unsigned page, unsigned offset, const char *hex) {
    struct change result = {256 * page + offset, strlen(hex) / 2, {0}};
    assert(page < 256 && offset < 256 && strlen(hex) % 2 == 0 && result.len <= 256 - offset);
    for (size_t i = 0; i < result.len; i++) {
        unsigned byte;
        assert(sscanf(hex + 2 * i, "%2x", &byte) == 1);
        result.data[i] = (uint8_t)byte;
    }
    return result;
}

struct line { bool trigger; struct change change; };
struct module {
    uint8_t pages[256 * 256];
    struct line rules[64];
    size_t next, count;
    bool sealed;
};

static void store(struct module *m, struct change c) {
    memcpy(m->pages + c.at, c.data, c.len);
}

static void write_page(struct module *m, struct change c) {
    store(m, c);
    if (m->next == m->count) { return; }
    struct change trigger = m->rules[m->next].change;
    if (trigger.at == c.at && trigger.len == c.len && memcmp(trigger.data, c.data, c.len) == 0) {
        while (++m->next < m->count && !m->rules[m->next].trigger) {
            store(m, m->rules[m->next].change);
        }
    }
}

static void load_script(struct module *m, const char *path) {
    FILE *input = fopen(path, "rb");
    char op[4], hex[513];
    unsigned page, offset;
    int n;
    assert(input);
    while ((n = fscanf(input, "%3s %u %u %512s", op, &page, &offset, hex)) != EOF) {
        assert(n == 4);
        bool trigger = strcmp(op, "on") == 0;
        assert(trigger || strcmp(op, "set") == 0);
        struct change c = span(page, offset, hex);
        if (!trigger && m->count == 0) { store(m, c); }
        else {
            assert(m->count < sizeof(m->rules) / sizeof(m->rules[0]));
            m->rules[m->count++] = (struct line){trigger, c};
        }
    }
    assert(!ferror(input));
    fclose(input);
}

static int32_t open_read(void *ctx, uint8_t addr, uint8_t page, uint8_t bank,
                         uint8_t offset, uint8_t *data, size_t len) {
    struct module *m = ctx;
    assert(!m->sealed && addr == 0x50 && !page && !bank && len <= 256u - offset);
    memcpy(data, m->pages + offset, len);
    return 0;
}

static int32_t forbidden_write(void *ctx, uint8_t addr, uint8_t page, uint8_t bank,
                               uint8_t offset, const uint8_t *data, size_t len) {
    (void)ctx; (void)addr; (void)page; (void)bank; (void)offset; (void)data; (void)len;
    assert(!"a procedure called the handle's transport write");
    return -1;
}

static void run(const char *root, const char *procedure, const char *scenario) {
    bool fail = strcmp(scenario, "failure") == 0;
    bool transport = strcmp(scenario, "transport") == 0;
    char path[4096], hex[513];
    struct module m = {0};
    openxcvr_unified_xcvr *h = NULL;
    openxcvr_unified_procedure *step = NULL;
    openxcvr_unified_error *err = NULL;
    openxcvr_unified_transport t = {sizeof(t), &m, open_read, forbidden_write};
    const char *reason;
    bool firmware = strcmp(procedure, "firmware") == 0;
    bool application = strcmp(procedure, "application") == 0;
    assert(snprintf(path, sizeof(path), "%s/tests/fixtures/unified-steppers/%s.script", root, procedure) > 0);
    load_script(&m, path);
    assert(openxcvr_unified_open_transport(&t, NULL, &h, &err) == 0 && h && !err);
    m.sealed = true;
    if (firmware) {
        const uint8_t image[] = {0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15};
        assert(openxcvr_unified_begin_firmware_update(h, image, sizeof(image), &step, &err) == 0);
        if (fail) { m.pages[37] = 0x81; }
        reason = "mailbox_busy";
    } else if (application) {
        const uint16_t lanes[] = {2, 3};
        assert(openxcvr_unified_begin_select_application(h, 1, lanes, 2, &step, &err) == 0);
        reason = "configuration_failed";
    } else {
        const uint16_t lanes[] = {1};
        assert(openxcvr_unified_begin_diagnostics(h, lanes, 1, &step, &err) == 0);
        reason = transport ? "action_failed" : "wait_out_of_bounds";
    }
    assert(step && !err);
    openxcvr_unified_close(h);
    assert(snprintf(path, sizeof(path), "%s/tests/golden/unified/cmis/stepper.%s.%s.json",
                    root, procedure, scenario) > 0);
    FILE *golden = fopen(path, "rb");
    assert(golden && fgetc(golden) == '[');
    for (int i = 0; i < 200; i++) {
        char *json = NULL;
        size_t len = 0;
        uint64_t elapsed = 0;
        openxcvr_unified_procedure_report_kind report;
        const uint8_t *data = NULL;
        size_t length = 0;
        assert(openxcvr_unified_procedure_next_json(step, &json, &len) == 0 && json);
        if (i) { assert(fgetc(golden) == ','); }
        for (size_t j = 0; j < len; j++) { assert(fgetc(golden) == (unsigned char)json[j]); }
        if (strstr(json, "\"kind\":\"finished\"") || strstr(json, "\"kind\":\"failure\"")) {
            assert(fgetc(golden) == ']' && fgetc(golden) == EOF);
            if (fail || transport) { assert(strstr(json, "\"kind\":\"failure\"") && strstr(json, reason)); }
            else { assert(strstr(json, "\"kind\":\"finished\"") && m.next == m.count); }
            assert(openxcvr_unified_procedure_report(step, OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_WAITED, NULL, 0, 0, &err)
                   == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST && err);
            openxcvr_unified_error_free(err);
            openxcvr_unified_string_free(json);
            openxcvr_unified_procedure_free(step);
            fclose(golden);
            printf("%s/%s parity ok\n", procedure, fail || transport ? reason : "success");
            return;
        }
        if (strstr(json, "\"kind\":\"wait\"")) {
            const char *minimum = strstr(json, "\"min_ns\":");
            assert(minimum && sscanf(minimum, "\"min_ns\":%" SCNu64, &elapsed) == 1);
            if (firmware && elapsed == UINT64_C(6000000000)) { m.pages[37] = 0; }
            if (fail && !firmware && !application) { elapsed--; }
            report = OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_WAITED;
        } else {
            const char *range = strstr(json, "\"range\":");
            unsigned bank = 0, offset = 0, page = 0, addr = 0;
            assert(range && sscanf(range, "\"range\":{\"bank\":%u,\"len\":%zu,\"offset\":%u,\"page\":%u,\"slave_addr\":%u}",
                                   &bank, &length, &offset, &page, &addr) == 5);
            assert(bank == 0 && addr == 0x50 && page < 256 && offset < 256 && length <= 256 - offset);
            if (strstr(json, "\"kind\":\"read\"")) {
                data = m.pages + 256 * page + offset;
                report = OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_READ;
            } else {
                assert(strstr(json, "\"kind\":\"write\"") && sscanf(json, "{\"bytes\":\"%512[0-9a-f]", hex) == 1);
                struct change c = span(page, offset, hex);
                assert(c.len == length);
                if (transport) {
                    static const uint8_t fault[] = "scripted \0I/O fault";
                    const uint8_t malformed[] = {0xff};
                    assert(openxcvr_unified_procedure_report(step, OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_FAILED,
                                                             malformed, sizeof(malformed), 0, &err)
                           == OPENXCVR_UNIFIED_ERROR_KIND_INVALID_REQUEST && err);
                    openxcvr_unified_error_free(err);
                    report = OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_FAILED;
                    data = fault;
                    length = sizeof(fault) - 1;
                } else {
                    write_page(&m, c);
                    if (fail && application && page == 16 && offset == 143) { m.pages[17 * 256 + 202] = 0x20; }
                    report = OPENXCVR_UNIFIED_PROCEDURE_REPORT_KIND_WRITTEN;
                    length = 0;
                }
            }
        }
        openxcvr_unified_string_free(json);
        assert(openxcvr_unified_procedure_report(step, report, data, length, elapsed, &err) == 0 && !err);
    }
    assert(!"procedure did not terminate");
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const char *procedures[] = {"firmware", "application", "diagnostics"};
    for (size_t i = 0; i < sizeof(procedures) / sizeof(procedures[0]); i++) {
        run(argv[1], procedures[i], "success");
        run(argv[1], procedures[i], "failure");
    }
    run(argv[1], "diagnostics", "transport");
    return 0;
}
