/* Compile and runtime test for generated/volatility/xcvr_volatility_tables.c. */
#include "volatility/xcvr_volatility_tables.h"

#include <assert.h>
#include <stdio.h>

int main(void) {
    /* CMIS 5.0..5.3: lower bytes 0..2 identity; 14..25 full 12-byte DOM; 4..13 COR/flags -> UNKNOWN. */
    uint8_t cmis53_id = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x50, 0, 0);
    assert(OPENXCVR_VOL_CLASS(cmis53_id) == OPENXCVR_VOL_IDENTITY);
    assert(OPENXCVR_VOL_READ_SAFE(cmis53_id));

    uint8_t cmis50_vcc = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x50, 0x50, 0, 16);
    assert(OPENXCVR_VOL_CLASS(cmis50_vcc) == OPENXCVR_VOL_DOM);
    assert(OPENXCVR_VOL_READ_SAFE(cmis50_vcc));

    /* Clear-on-read flag bytes (CMIS lower 4..13) must fail closed (UNKNOWN, never READ_SAFE). */
    assert(openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x50, 0, 8) == OPENXCVR_VOL_UNKNOWN);

    /* CMIS 5.0..5.3 DOM window is (14, 12); CMIS 5.4 and rev-0 intersection shorten to (14, 6). */
    const struct openxcvr_dom_window *cmis50_win =
        openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x50, 0x50, 0, 14, 12);
    assert(cmis50_win != NULL && cmis50_win->dev_addr == 0x50 && cmis50_win->page == 0 &&
           cmis50_win->offset == 14 && cmis50_win->length == 12);
    const struct openxcvr_dom_window *cmis54_win =
        openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 14, 6);
    assert(cmis54_win != NULL && cmis54_win->offset == 14 && cmis54_win->length == 6);
    assert(openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x54, 0x50, 0, 14, 12) == NULL);

    /* SFF-8636 rev-0 intersection: byte 0 identity, 22..57 full 36-byte DOM window, 2..21 UNKNOWN. */
    uint8_t qsfp_id = openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_SFF8636, 0, 0x50, 0, 0);
    assert(OPENXCVR_VOL_CLASS(qsfp_id) == OPENXCVR_VOL_IDENTITY && OPENXCVR_VOL_READ_SAFE(qsfp_id));
    assert(openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_SFF8636, 0, 0x50, 0, 3) == OPENXCVR_VOL_UNKNOWN);
    const struct openxcvr_dom_window *qsfp_win =
        openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_SFF8636, 0, 0x50, 0, 22, 36);
    assert(qsfp_win != NULL && qsfp_win->offset == 22 && qsfp_win->length == 36);

    /* SFF-8472 rev-0 intersection: full 10-byte A2h 96..105 DOM window. */
    const struct openxcvr_dom_window *sfp_win =
        openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_SFF8472, 0, 0x51, 0, 96, 10);
    assert(sfp_win != NULL && sfp_win->offset == 96 && sfp_win->length == 10);

    /* Unknown family / bad address / zero length fail closed. */
    assert(openxcvr_vol_byte_lookup(0, 0x53, 0x50, 0, 0) == OPENXCVR_VOL_UNKNOWN);
    assert(openxcvr_vol_byte_lookup(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x52, 0, 0) == OPENXCVR_VOL_UNKNOWN);
    assert(openxcvr_vol_dom_window(OPENXCVR_VOL_FAM_CMIS, 0x53, 0x50, 0, 14, 0) == NULL);

    puts("volatility tables C unit: all checks passed");
    return 0;
}
