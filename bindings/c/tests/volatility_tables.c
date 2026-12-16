/* Compile and runtime test for generated/volatility/xcvr_volatility_tables.c. */
#include "volatility/xcvr_volatility_tables.h"

#include <assert.h>
#include <stdio.h>

int main(void) {
    /* CMIS 5.3 & 5.4: lower bytes 0..2 identity; 14..17 qualified DOM; 18..19 unqualified -> UNKNOWN. */
    uint8_t cmis53_id = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x50, 0, 0);
    assert(OPENXCVR_VOL_CLASS(cmis53_id) == OPENXCVR_VOL_IDENTITY);
    assert(OPENXCVR_VOL_READ_SAFE(cmis53_id));

    uint8_t cmis54_temp = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 14);
    assert(OPENXCVR_VOL_CLASS(cmis54_temp) == OPENXCVR_VOL_DOM);
    assert(OPENXCVR_VOL_READ_SAFE(cmis54_temp));

    /* CMIS 5.0 cleared read_effect on temp/vcc -> fail closed (UNKNOWN, not READ_SAFE). */
    uint8_t cmis50_vcc = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x50, 0x50, 0, 16);
    assert(OPENXCVR_VOL_CLASS(cmis50_vcc) == OPENXCVR_VOL_UNKNOWN);
    assert(!OPENXCVR_VOL_READ_SAFE(cmis50_vcc));

    const struct openxcvr_dom_window *cmis_win =
        openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 14, 4);
    assert(cmis_win != NULL && cmis_win->dev_addr == 0x50 && cmis_win->page == 0 &&
           cmis_win->offset == 14 && cmis_win->length == 4);
    assert(openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 14, 6) == NULL);
    assert(openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x50, 0x50, 0, 14, 2) == NULL);

    /* SFF-8636 2.11 (0x09): byte 22..23 qualified DOM, spacer 24..25 fail closed. */
    uint8_t qsfp_temp = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_SFF8636, 0x09, 0x50, 0, 22);
    assert(OPENXCVR_VOL_CLASS(qsfp_temp) == OPENXCVR_VOL_DOM && OPENXCVR_VOL_READ_SAFE(qsfp_temp));
    uint8_t qsfp_spacer = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_SFF8636, 0x09, 0x50, 0, 24);
    assert(qsfp_spacer == OPENXCVR_VOL_UNKNOWN);
    assert(openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_SFF8636, 0x05, 0x50, 0, 22) == OPENXCVR_VOL_UNKNOWN);

    /* SFF-8472 12.3 (0x08): full 10-byte A2h 96..105 DOM window qualified; 11.4 (0x07) fail closed. */
    const struct openxcvr_dom_window *sfp_win =
        openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_SFF8472, 0x08, 0x51, 0, 96, 10);
    assert(sfp_win != NULL && sfp_win->offset == 96 && sfp_win->length == 10);
    assert(openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_SFF8472, 0x07, 0x51, 0, 96, 2) == NULL);

    /* Unknown family / bad address / zero length fail closed. */
    assert(openxcvr_vol_byte_lookup(0, 0x53, 0x50, 0, 0) == OPENXCVR_VOL_UNKNOWN);
    assert(openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x52, 0, 0) == OPENXCVR_VOL_UNKNOWN);
    assert(openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x50, 0, 14, 0) == NULL);

    puts("volatility tables C unit: all checks passed");
    return 0;
}
