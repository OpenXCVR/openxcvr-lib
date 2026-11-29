#include <openxcvr/unified.h>
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static void load(const char *root, const char *stem, const char *suffix, uint8_t *out, size_t len) {
    char path[4096];
    int n = snprintf(path, sizeof(path), "%s/tests/fixtures/%s.%s.bin", root, stem, suffix);
    assert(n > 0 && (size_t)n < sizeof(path));
    FILE *f = fopen(path, "rb");
    assert(f && fread(out, 1, len, f) == len);
    assert(fgetc(f) == EOF && !ferror(f) && fclose(f) == 0);
}

static openxcvr_unified_readings *read(const uint8_t *image, size_t len, const char *label) {
    openxcvr_unified_xcvr *h = NULL;
    openxcvr_unified_readings *r = NULL;
    openxcvr_unified_error *e = NULL;
    assert(openxcvr_unified_open_bytes(image, len, NULL, &h, &e) == 0 && h && !e);
    int32_t rc = openxcvr_unified_read_readings(h, &r, &e);
    openxcvr_unified_close(h);
    if (rc != 0) {
        assert(!r && e && e->kind == rc);
        fprintf(stderr, "%s: typed readings returned %d: %s\n", label, rc, e->message.data);
        openxcvr_unified_error_free(e);
    } else {
        assert(r && !e && r->size == sizeof(*r) && r->version == OPENXCVR_UNIFIED_READINGS_VERSION);
        assert(!r->standard.assumed);
    }
    return r;
}

static void put_f32(uint8_t *p, float value) {
    uint32_t bits = 0;
    memcpy(&bits, &value, sizeof(bits));
    p[0] = (uint8_t)(bits >> 24);
    p[1] = (uint8_t)(bits >> 16);
    p[2] = (uint8_t)(bits >> 8);
    p[3] = (uint8_t)bits;
}

static void check_tx(const openxcvr_unified_readings *r, bool no_power, double bias_ma) {
    assert(r->has_tx_power_dbm && r->tx_power_dbm.count == 1 && r->tx_power_dbm.items);
    assert(r->has_tx_bias_ma && r->tx_bias_ma.count == 1 && r->tx_bias_ma.items);
    assert(r->tx_power_dbm.items[0].lane == 1 && r->tx_bias_ma.items[0].lane == 1);
    assert(r->tx_power_dbm.items[0].value.no_power == no_power);
    if (!no_power) { assert(fabs(r->tx_power_dbm.items[0].value.dbm) < 1e-12); }
    assert(fabs(r->tx_bias_ma.items[0].value - bias_ma) < 1e-12);
}

static void check_rx(const openxcvr_unified_readings *r, bool no_power, double dbm) {
    assert(r->has_rx_power_dbm && r->rx_power_dbm.count == 1 && r->rx_power_dbm.items);
    assert(r->rx_power_dbm.items[0].lane == 1);
    assert(r->rx_power_dbm.items[0].value.no_power == no_power);
    if (!no_power) { assert(fabs(r->rx_power_dbm.items[0].value.dbm - dbm) < 1e-9); }
}

static void check_power_lane(uint16_t lane, openxcvr_unified_dbm value, uint16_t index) {
    const double dbm[] = {0.0, 0.0, -10.0, -20.0};
    assert(lane == index + 1);
    assert(value.no_power == (index == 1));
    if (index != 1) { assert(fabs(value.dbm - dbm[index]) < 1e-12); }
}

static void check_qsfp(const char *root, const char *stem, uint8_t revision) {
    uint8_t image[256];
    const uint8_t words[] = {0x27, 0x10, 0, 0, 0x03, 0xe8, 0, 100};
    load(root, stem, "lower", image, 128);
    load(root, stem, "page-00h", image + 128, 128);
    assert(image[1] == revision);
    memcpy(image + 34, words, sizeof(words));
    memcpy(image + 50, words, sizeof(words));
    image[220] = 0x04; /* TX only; nonzero RX samples stay unread */
    openxcvr_unified_readings *tx = read(image, sizeof(image), stem);
    assert(tx && tx->standard.reported_revision == revision);
    assert(!tx->has_temperature_c && !tx->has_supply_voltage_v);
    assert(!tx->has_rx_power_dbm && !tx->has_tx_bias_ma);
    assert(tx->has_tx_power_dbm && tx->tx_power_dbm.count == 4 && tx->tx_power_dbm.items);
    for (uint16_t i = 0; i < 4; ++i) { check_power_lane(tx->tx_power_dbm.items[i].lane, tx->tx_power_dbm.items[i].value, i); }
    openxcvr_unified_readings_free(tx);
    image[220] = 0x08; /* average RX only; nonzero TX samples stay unread */
    openxcvr_unified_readings *rx = read(image, sizeof(image), stem);
    assert(rx && rx->standard.reported_revision == revision);
    assert(!rx->has_temperature_c && !rx->has_supply_voltage_v);
    assert(!rx->has_tx_power_dbm && !rx->has_tx_bias_ma);
    assert(rx->has_rx_power_dbm && rx->rx_power_dbm.count == 4 && rx->rx_power_dbm.items);
    for (uint16_t i = 0; i < 4; ++i) { check_power_lane(rx->rx_power_dbm.items[i].lane, rx->rx_power_dbm.items[i].value, i); }
    openxcvr_unified_readings_free(rx);
    image[220] = 0xc7; /* TX plus both reserved regions, not average RX */
    openxcvr_unified_readings *reserved = read(image, sizeof(image), "QSFP reserved with TX");
    assert(reserved && reserved->has_tx_power_dbm && !reserved->has_rx_power_dbm);
    openxcvr_unified_readings_free(reserved);
    image[220] = 0xd3; /* voltage and reserved, neither TX nor average RX */
    openxcvr_unified_readings *off = read(image, sizeof(image), "QSFP TX not advertised");
    assert(off && off->has_supply_voltage_v && !off->has_tx_power_dbm && !off->has_rx_power_dbm);
    assert(!off->tx_power_dbm.items && off->tx_power_dbm.count == 0);
    assert(!off->rx_power_dbm.items && off->rx_power_dbm.count == 0);
    openxcvr_unified_readings_free(off);
}

static void check_cmis_tx(const char *root) {
    const char *stem = "cmis/fboss-cmis-5-3-osfp-800g-zr";
    uint8_t image[19 * 128] = {0};
    load(root, stem, "lower", image, 128);
    load(root, stem, "page-00h", image + 128, 128);
    load(root, stem, "page-01h", image + 2 * 128, 128);
    load(root, stem, "page-11h", image + 18 * 128, 128);
    assert(image[1] == 0x53 && image[210] == 0xfe);
    openxcvr_unified_readings *r = read(image, sizeof(image), stem);
    assert(r && r->standard.reported_revision == 0x53);
    /* OIF-CMIS-05.3 Tables 8-10/8-49/8-52: Aux2 (0x2d52) is absolute °C. */
    assert(OPENXCVR_UNIFIED_READINGS_VERSION == 1);
    assert(image[20] == 0x2d && image[21] == 0x52);
    assert(r->has_laser_temperature_c && r->laser_temperature_c == 45.3203125);
    assert(!r->has_tec_current_ma);
    assert(r->has_tx_power_dbm && r->tx_power_dbm.count == 1);
    assert(r->tx_power_dbm.items && r->tx_power_dbm.items[0].lane == 1);
    assert(!r->tx_power_dbm.items[0].value.no_power);
    assert(fabs(r->tx_power_dbm.items[0].value.dbm - 1.012658) < 1e-6);
    assert(r->has_tx_bias_ma && r->tx_bias_ma.count == 1 && r->tx_bias_ma.items);
    assert(r->tx_bias_ma.items[0].lane == 1);
    assert(fabs(r->tx_bias_ma.items[0].value - 230.6) < 1e-9);
    /* CMIS 5.3 Table 8-89: 0x336f × 0.1 µW = 1.3167 mW. */
    check_rx(r, false, 1.194868355646357);

    /* Named and area JSON allocations from the unmodified capture outlive the handle. */
    openxcvr_unified_xcvr *h = NULL;
    openxcvr_unified_error *e = NULL;
    char *json = NULL;
    size_t len = 0;
    assert(openxcvr_unified_open_bytes(image, sizeof(image), NULL, &h, &e) == 0 && h && !e);
    char *rx_json = NULL, *area_json = NULL;
    size_t rx_len = 0, area_len = 0;
    assert(openxcvr_unified_get_value_json(h, OPENXCVR_UNIFIED_CONCEPT_TX_BIAS_MA, &json, &len) == 0);
    assert(openxcvr_unified_get_value_json(h, OPENXCVR_UNIFIED_CONCEPT_RX_POWER_DBM, &rx_json, &rx_len) == 0);
    assert(openxcvr_unified_read_readings_json(h, &area_json, &area_len) == 0);
    char *laser_json = NULL;
    size_t laser_len = 0;
    assert(openxcvr_unified_get_value_json(h, OPENXCVR_UNIFIED_CONCEPT_LASER_TEMPERATURE_C,
                                         &laser_json, &laser_len) == 0);
    openxcvr_unified_close(h);
    assert(json && len == strlen(json));
    assert(strstr(json, "\"concept\":\"tx_bias_ma\""));
    const char *lane_value = strstr(json, "\"value\":[{\"lane\":1,\"value\":");
    double ma = 0;
    assert(lane_value && sscanf(lane_value, "\"value\":[{\"lane\":1,\"value\":%lf", &ma) == 1);
    assert(fabs(ma - 230.6) < 1e-9);
    openxcvr_unified_string_free(json);
    assert(rx_json && rx_len == strlen(rx_json) && strstr(rx_json, "\"concept\":\"rx_power_dbm\""));
    lane_value = strstr(rx_json, "\"value\":[{\"lane\":1,\"value\":{\"dbm\":");
    double dbm = 0;
    assert(lane_value && sscanf(lane_value, "\"value\":[{\"lane\":1,\"value\":{\"dbm\":%lf", &dbm) == 1);
    assert(fabs(dbm - 1.194868355646357) < 1e-9);
    openxcvr_unified_string_free(rx_json);
    assert(laser_json && laser_len == strlen(laser_json));
    assert(strstr(laser_json, "\"concept\":\"laser_temperature_c\"") && strstr(laser_json, "\"value\":45.3203125"));
    openxcvr_unified_string_free(laser_json);
    assert(area_json && strstr(area_json, "\"laser_temperature_c\":45.3203125"));
    assert(!strstr(area_json, "\"tec_current_ma\""));
    char path[4096], golden[1024];
    const int n = snprintf(path, sizeof(path), "%s/tests/golden/unified/%s.readings.json", root, stem);
    assert(n > 0 && (size_t)n < sizeof(path));
    FILE *f = fopen(path, "rb");
    assert(f);
    size_t expected_len = fread(golden, 1, sizeof(golden), f);
    assert(feof(f) && !ferror(f) && fclose(f) == 0);
    assert(area_json && area_len == expected_len && memcmp(area_json, golden, area_len) == 0);
    openxcvr_unified_string_free(area_json);

    /* A second typed result (×2 bias, zero RX) does not borrow or alias r. */
    image[2 * 128 + (160 - 128)] = 0x0f;
    memset(image + 18 * 128 + (186 - 128), 0, 2);
    openxcvr_unified_readings *second = read(image, sizeof(image), "CMIS 5.3 synthetic ×2");
    assert(second && second->has_tx_bias_ma && second->tx_bias_ma.count == 1);
    assert(second->tx_bias_ma.items && second->tx_bias_ma.items[0].lane == 1);
    assert(second->tx_bias_ma.items != r->tx_bias_ma.items);
    assert(fabs(second->tx_bias_ma.items[0].value - 115.3) < 1e-9);
    check_rx(second, true, 0);
    assert(second->rx_power_dbm.items != r->rx_power_dbm.items);
    openxcvr_unified_readings_free(second);
    assert(fabs(r->tx_bias_ma.items[0].value - 230.6) < 1e-9);
    check_rx(r, false, 1.194868355646357);
    openxcvr_unified_readings_free(r);
    puts("CMIS 5.3 FBOSS named and owned typed: lane 1 RX 1.194868355646357 dBm, TX 1.012658 dBm, bias 230.6 mA, laser temperature 45.3203125 C; canonical readings match");
}

int main(int argc, char **argv) {
    uint8_t image[512] = {0};
    uint8_t *a2 = image + 256;
    const uint8_t calibration[] = {1, 128, 0xff, 0x06, 1, 64, 0xf6, 0x3c};
    assert(argc == 2);
    /* SFF-8472 Rev 12.5a, with two 256-byte windows in the flat ABI. */
    load(argv[1], "sff-8472/synthetic-sff8472-rev12-5", "a0h", image, 128);
    load(argv[1], "sff-8472/synthetic-sff8472-rev12-5", "a2h", a2, 256);
    assert(image[94] == 0x0a);
    memcpy(a2 + 76, calibration, sizeof(calibration));
    a2[100] = 0x02; a2[101] = 0xee; /* bias raw 750 in both cases */

    memset(a2 + 56, 0, 20);
    put_f32(a2 + 72, 10000.0f); /* degree 0; raw 0 is still 0 dBm, not no_power */
    a2[104] = 0; a2[105] = 0;
    image[92] = 0x50;
    a2[102] = 0x07; a2[103] = 0xd0; /* power raw 2000, calibrated to no power */
    openxcvr_unified_readings *older = read(image, sizeof(image), "external calibration");
    image[92] = 0x60;
    a2[102] = 0x27; a2[103] = 0x10; /* power raw 10000, finite 0 dBm */
    a2[104] = 0x27; a2[105] = 0x10; /* internal RX 10000 counts is 0 dBm */
    openxcvr_unified_readings *newer = read(image, sizeof(image), "internal calibration");
    assert(older && newer);
    assert(older->standard.reported_revision == 0x0a && newer->standard.reported_revision == 0x0a);
    /* Both handles are already closed. Neither live result may borrow the
     * handle storage, the input bytes, or any allocation of the other result. */
    check_tx(older, true, 1.75);
    check_rx(older, false, 0.0);
    check_tx(newer, false, 1.5);
    check_rx(newer, false, 0.0);
    openxcvr_unified_readings_free(newer);
    check_tx(older, true, 1.75);
    openxcvr_unified_readings_free(older);

    /* A0h still advertises DDM. Supply the scalar words at A2h[96..99],
     * but stop before either TX word: the area succeeds with absent lanes. */
    openxcvr_unified_readings *absent = read(image, 256 + 100, "absent TX words");
    assert(absent && absent->has_temperature_c && absent->has_supply_voltage_v);
    assert(!absent->has_tx_power_dbm && !absent->has_tx_bias_ma && !absent->has_rx_power_dbm);
    assert(!absent->tx_power_dbm.items && absent->tx_power_dbm.count == 0);
    assert(!absent->tx_bias_ma.items && absent->tx_bias_ma.count == 0);
    assert(!absent->rx_power_dbm.items && absent->rx_power_dbm.count == 0);
    openxcvr_unified_readings_free(absent);

    /* External polynomial: degree 2 = 10, degree 1 = 100, degree 0 = 1000, raw 3.
     * 1390 counts of 0.1 µW. All-zero coefficients with raw 4000 are no_power. */
    memset(a2 + 56, 0, 20);
    put_f32(a2 + 64, 10.0f);
    put_f32(a2 + 68, 100.0f);
    put_f32(a2 + 72, 1000.0f);
    a2[104] = 0; a2[105] = 3;
    image[92] = 0x50;
    openxcvr_unified_readings *poly = read(image, sizeof(image), "external polynomial");
    assert(poly);
    {
        const double watts = 1390.0 / 10000000.0;
        check_rx(poly, false, 10.0 * log10(watts * 1000.0));
    }
    openxcvr_unified_readings_free(poly);
    memset(a2 + 56, 0, 20);
    a2[104] = 0x0f; a2[105] = 0xa0; /* raw 4000, calibrated zero */
    openxcvr_unified_readings *zero = read(image, sizeof(image), "calibrated zero");
    assert(zero);
    check_rx(zero, true, 0.0);
    openxcvr_unified_readings_free(zero);
    check_qsfp(argv[1], "sff-8636/synthetic-sff8636-rev2-11", 0x09);
    check_qsfp(argv[1], "sff-8636/synthetic-sff8636-rev2-12", 0x0a);
    puts("SFF-8636 Rev 2.11/2.12 typed lanes 1–4: 0 dBm, no_power, -10 dBm, -20 dBm; TX gated by byte 220.2, average RX by byte 220.3");
    check_cmis_tx(argv[1]);
    openxcvr_unified_readings_free(NULL);
    puts("SFF-8472 12.5a typed lane 1: TX no_power/1.75 mA and 0 dBm/1.5 mA; RX 0 dBm, polynomial and no_power; absent words passed");
    return 0;
}
