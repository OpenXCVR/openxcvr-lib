/* Contract over a live-shaped SFF-8472 transport, with nonzero latched flags. */
#include <openxcvr/unified.h>
#include <assert.h>
#include <string.h>

struct image { uint8_t a0[128], a2[128]; size_t payload_reads; };

static int32_t read_bytes(void *ctx, uint8_t addr, uint8_t page, uint8_t bank,
                          uint8_t offset, uint8_t *buf, size_t len) {
    struct image *image = ctx;
    assert(page == 0 && bank == 0 && offset + len <= 128);
    if (addr == 0x50 || addr == 0xa0) { memcpy(buf, image->a0 + offset, len); return 0; }
    assert(addr == 0xa2);
    assert(offset + len <= 40 || (offset >= 96 && offset + len <= 106));
    ++image->payload_reads;
    memcpy(buf, image->a2 + offset, len);
    return 0;
}

int main(void) {
    struct image image = {0};
    openxcvr_unified_transport transport = {sizeof(transport), &image, read_bytes, NULL};
    openxcvr_unified_xcvr *handle = NULL;
    openxcvr_unified_error *error = NULL;
    openxcvr_unified_health *health = NULL;
    openxcvr_unified_capability capability;
    char *json = NULL;
    size_t len = 0;
    image.a0[0] = 3; image.a0[92] = 0x60; image.a0[94] = 10;
    /* TX: 0 mW trips the exactly-zero low alarm, despite nonzero flags. */
    image.a2[24] = 0x13; image.a2[25] = 0x88;
    image.a2[28] = 0x0f; image.a2[29] = 0xa0;
    image.a2[30] = 0x01; image.a2[31] = 0xf4;
    memset(image.a2 + 112, 0xff, 6);
    assert(openxcvr_unified_open_transport(&transport, NULL, &handle, &error) == 0 && handle && !error);
    assert(openxcvr_unified_check_support(handle, OPENXCVR_UNIFIED_CONCEPT_TX_POWER_DBM_HEALTH,
                                          &capability, &error) == 0 && capability.supported && !error);
    assert(image.payload_reads == 0);
    assert(openxcvr_unified_read_health(handle, &health, &error) == 0 && health && !error);
    assert(health->version == 1 && health->version == OPENXCVR_UNIFIED_HEALTH_VERSION);
    assert(health->size == sizeof(*health));
    assert(health->has_tx_power_dbm_health && health->tx_power_dbm_health.count == 1);
    assert(!health->has_tec_current_ma_health);
    const openxcvr_unified_tx_power_dbm_health_lane *lane = health->tx_power_dbm_health.items;
    assert(lane->lane == 1 && lane->value.has_low_alarm && lane->value.low_alarm.no_power);
    assert(lane->value.has_verdict && lane->value.verdict.value == OPENXCVR_UNIFIED_HEALTH_VERDICT_ALARM);
    assert(lane->value.has_tripped_bound && lane->value.tripped_bound.value == OPENXCVR_UNIFIED_TRIPPED_BOUND_LOW_ALARM);
    openxcvr_unified_health_free(health);
    assert(openxcvr_unified_read_health_json(handle, &json, &len) == 0 && len == strlen(json));
    assert(strstr(json, "\"low_alarm\":{\"no_power\":true}"));
    assert(strstr(json, "\"tripped_bound\":{\"name\":\"low_alarm\",\"unified\":\"low_alarm\"}"));
    openxcvr_unified_string_free(json);
    openxcvr_unified_close(handle);
    return 0;
}
