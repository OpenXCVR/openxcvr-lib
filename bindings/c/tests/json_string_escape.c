/* High-byte JSON string escaping regression (Advisory 1).
 *
 * The SFF-8636 and SFF-8472 aggregate JSON decoders emit the decoded EEPROM
 * ASCII identity fields (vendor_name/pn/rev/sn, date_code) through jw_string,
 * which walks a NUL-terminated char array. The generated decoders copy those
 * cells verbatim (openxcvr_copy_ascii only trims trailing spaces), so an
 * unprogrammed (0xFF) or non-ASCII cell arrives here as a byte >= 0x80;
 * jw_string must escape it as \u00xx (like jw_bytes_string, which the CMIS
 * aggregate decoder already used) instead of emitting a raw byte that makes
 * the document invalid UTF-8.
 *
 * Driven through the ACTUAL public entrypoints openxcvr_decode_sff8636_json,
 * openxcvr_decode_sff8472_json and openxcvr_decode_cmis_json over synthetic
 * in-memory pages - no corpus file is read or modified. Each case fills the
 * identity cells with raw bytes >= 0x80, decodes the page structs with the
 * generated page decoders exactly as the page loaders do, then asserts on the
 * aggregate JSON:
 *   - the hand-transcribed expected identity literals are present,
 *   - the whole document is US-ASCII JSON: no byte >= 0x80, no raw control
 *     byte, and every backslash starts a complete \uXXXX / short escape.
 *
 * Expected literals are transcribed from the byte pattern below, never from a
 * decoder run. */

#include "openxcvr/openxcvr.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* High bytes, including the pair 0xC3 0xA9 that a UTF-8 reader would
 * otherwise swallow as one printable character, plus a 0x7E printable cell
 * that must stay raw. No 0x00: the field is a NUL-terminated C string. */
static const unsigned char HIGH_BYTES[16] = {
    0xC3, 0xA9, 0xFF, 0x80, 0x9F, 0xE2, 0x82, 0xAC,
    0xB0, 0x81, 0x8F, 0x90, 0xA0, 0xC2, 0xFE, 0x7E,
};

/* Literal expectation for HIGH_BYTES: every byte >= 0x80 as lowercase \u00xx,
 * the 0x7E cell raw. Hand-transcribed, never derived from a decoder run. */
static const char HIGH_BYTES_ESCAPED[] =
    "\\u00c3\\u00a9\\u00ff\\u0080\\u009f\\u00e2\\u0082\\u00ac"
    "\\u00b0\\u0081\\u008f\\u0090\\u00a0\\u00c2\\u00fe~";

/* Eight date code cells whose first six - the window the identity renders -
 * are all >= 0x80: 0xB0 0x81 0x8F 0x90 0xA0 0xC2, including the C1 control
 * range bytes 0x81/0x8F/0x90; the trailing 0xFE 0x7E cells sit beyond that
 * window. SFF-8636 renders year+month+day and SFF-8472/CMIS render the first
 * six of the eight cells, so one expected literal covers all three. */
static const unsigned char DATE_BYTES[8] = {
    0xB0, 0x81, 0x8F, 0x90, 0xA0, 0xC2, 0xFE, 0x7E,
};

static const char DATE_CODE_ESCAPED[] =
    "\\u00b0\\u0081\\u008f\\u0090\\u00a0\\u00c2";

/* Two-byte vendor_rev cells: 0xE2 0x82. */
static const unsigned char REV_BYTES[2] = { 0xE2, 0x82 };

static const char REV_ESCAPED[] = "\\u00e2\\u0082";

typedef openxcvr_status (*json_decode_fn)(
    const void *pages,
    char *buf,
    size_t len,
    size_t *written
);

/* Same void*-erased adapters the parity runner uses, so one two-pass helper
 * covers all three families. */
static openxcvr_status decode_sff8636(const void *pages, char *buf, size_t len, size_t *written) {
    return openxcvr_decode_sff8636_json((const openxcvr_sff8636_pages *)pages, buf, len, written);
}

static openxcvr_status decode_sff8472(const void *pages, char *buf, size_t len, size_t *written) {
    return openxcvr_decode_sff8472_json((const openxcvr_sff8472_pages *)pages, buf, len, written);
}

static openxcvr_status decode_cmis(const void *pages, char *buf, size_t len, size_t *written) {
    return openxcvr_decode_cmis_json((const openxcvr_cmis_pages *)pages, buf, len, written);
}

/* Two-pass sizing/writing decode through one public entrypoint. Returns the
 * heap JSON (caller frees) or NULL after reporting the failure. */
static char *decode_json(json_decode_fn decode, const void *pages, const char *label) {
    size_t needed = 0;
    openxcvr_status status = decode(pages, NULL, 0, &needed);
    if (status != OPENXCVR_ERR_SHORT_BUFFER && status != OPENXCVR_OK) {
        fprintf(stderr, "%s: size pass failed: %s\n", label, openxcvr_status_string(status));
        return NULL;
    }
    char *json = (char *)malloc(needed);
    if (json == NULL) {
        fprintf(stderr, "%s: malloc failed\n", label);
        return NULL;
    }
    status = decode(pages, json, needed, &needed);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: decode failed: %s\n", label, openxcvr_status_string(status));
        free(json);
        return NULL;
    }
    return json;
}

/* The document must be pure US-ASCII: no byte >= 0x80 anywhere (so it is
 * valid UTF-8 by construction), no raw control byte, and every escape inside
 * a string complete and well formed. */
static int json_is_ascii_only(const char *json, const char *label) {
    const size_t n = strlen(json);
    int in_string = 0;
    size_t i = 0;
    while (i < n) {
        unsigned char c = (unsigned char)json[i];
        if (c >= 0x80 || c < 0x20) {
            fprintf(stderr, "%s: raw byte 0x%02X at offset %lu\n",
                    label, (unsigned)c, (unsigned long)i);
            return 0;
        }
        if (in_string && c == '\\') {
            if (i + 1 >= n) {
                fprintf(stderr, "%s: trailing backslash at offset %lu\n",
                        label, (unsigned long)i);
                return 0;
            }
            unsigned char e = (unsigned char)json[i + 1];
            if (e == 'u') {
                if (i + 5 >= n) {
                    fprintf(stderr, "%s: truncated \\u escape at offset %lu\n",
                            label, (unsigned long)i);
                    return 0;
                }
                for (size_t k = 0; k < 4; k++) {
                    unsigned char h = (unsigned char)json[i + 2 + k];
                    int hex = (h >= '0' && h <= '9') || (h >= 'a' && h <= 'f')
                        || (h >= 'A' && h <= 'F');
                    if (!hex) {
                        fprintf(stderr, "%s: \\u escape has non-hex byte 0x%02X at offset %lu\n",
                                label, (unsigned)h, (unsigned long)(i + 2 + k));
                        return 0;
                    }
                }
                i += 6;
                continue;
            }
            if (e == '"' || e == '\\' || e == '/' || e == 'b' || e == 'f'
                || e == 'n' || e == 'r' || e == 't') {
                i += 2;
                continue;
            }
            fprintf(stderr, "%s: invalid escape \\0x%02X at offset %lu\n",
                    label, (unsigned)e, (unsigned long)i);
            return 0;
        }
        if (c == '"') {
            in_string = !in_string;
        }
        i++;
    }
    if (in_string) {
        fprintf(stderr, "%s: unterminated string literal\n", label);
        return 0;
    }
    return 1;
}

/* `"field":"<value>"` must appear verbatim in the document. */
static int require_field(const char *json, const char *field, const char *value, const char *label) {
    char token[512];
    int written = snprintf(token, sizeof(token), "\"%s\":\"%s\"", field, value);
    if (written < 0 || (size_t)written >= sizeof(token)) {
        fprintf(stderr, "%s: expectation for %s does not fit the token buffer\n", label, field);
        return 0;
    }
    if (strstr(json, token) == NULL) {
        fprintf(stderr, "%s: expected %s in JSON:\n%s\n", label, token, json);
        return 0;
    }
    return 1;
}

static int check_document(const char *json, const char *label) {
    int ok = require_field(json, "decode_status", "ok", label);
    ok = ok && json_is_ascii_only(json, label);
    return ok;
}

/* SFF-8636 Page 00h upper administrative identity cells (file offsets
 * 128..255, raw index = offset - 128): vendor_name 20..35, vendor_pn 40..55,
 * vendor_rev 56..57, vendor_sn 68..83, date year/month/day 84..89. */
static int check_sff8636(void) {
    const char *label = "sff8636";
    openxcvr_sff8636_pages pages;
    memset(&pages, 0, sizeof(pages));
    memcpy(&pages.page00h_raw[20], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.page00h_raw[40], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.page00h_raw[56], REV_BYTES, sizeof(REV_BYTES));
    memcpy(&pages.page00h_raw[68], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.page00h_raw[84], DATE_BYTES, sizeof(DATE_BYTES));

    openxcvr_status status = openxcvr_decode_sff8636_page00h_upper_administrative(
        pages.page00h_raw, sizeof(pages.page00h_raw), &pages.page00h);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: page 00h decode failed: %s\n", label, openxcvr_status_string(status));
        return 1;
    }
    status = openxcvr_decode_sff8636_lower_memory(
        pages.lower_raw, sizeof(pages.lower_raw), &pages.lower);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: lower decode failed: %s\n", label, openxcvr_status_string(status));
        return 1;
    }

    char *json = decode_json(decode_sff8636, &pages, label);
    if (json == NULL) {
        return 1;
    }
    int ok = check_document(json, label);
    ok = ok && require_field(json, "vendor_name", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "vendor_pn", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "vendor_rev", REV_ESCAPED, label);
    ok = ok && require_field(json, "vendor_sn", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "date_code", DATE_CODE_ESCAPED, label);
    free(json);
    return ok ? 0 : 1;
}

/* SFF-8472 A0h base-memory identity cells: vendor_name 20..35, vendor_pn
 * 40..55, vendor_sn 68..83, date_code 84..91 (the identity renders the first
 * six). A0h byte 92 (digital_diagnostics_implemented) stays clear, so the
 * monitoring/flags/lanes blocks are null and cannot carry high bytes. */
static int check_sff8472(void) {
    const char *label = "sff8472";
    openxcvr_sff8472_pages pages;
    memset(&pages, 0, sizeof(pages));
    memcpy(&pages.a0h_raw[20], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.a0h_raw[40], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.a0h_raw[68], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.a0h_raw[84], DATE_BYTES, sizeof(DATE_BYTES));

    openxcvr_status status = openxcvr_decode_page_a0h_base_memory(
        pages.a0h_raw, sizeof(pages.a0h_raw), &pages.a0h);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: A0h decode failed: %s\n", label, openxcvr_status_string(status));
        return 1;
    }
    status = openxcvr_decode_page_a2h_diagnostics_base(
        pages.a2h_raw, sizeof(pages.a2h_raw), &pages.a2h);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: A2h decode failed: %s\n", label, openxcvr_status_string(status));
        return 1;
    }

    char *json = decode_json(decode_sff8472, &pages, label);
    if (json == NULL) {
        return 1;
    }
    int ok = check_document(json, label);
    ok = ok && require_field(json, "vendor_name", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "vendor_pn", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "vendor_sn", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "date_code", DATE_CODE_ESCAPED, label);
    free(json);
    return ok ? 0 : 1;
}

/* CMIS Page 00h administrative identity cells (raw indices): vendor_name
 * 1..16, vendor_pn 20..35, vendor_rev 36..37, vendor_sn 38..53, date_code
 * 54..59. Lower byte 1 carries the CMIS revision context (0x40 = 4.0); no
 * Page 01h/11h is supplied, so the lanes/flags blocks stay null. */
static int check_cmis(void) {
    const char *label = "cmis";
    openxcvr_cmis_pages pages;
    memset(&pages, 0, sizeof(pages));
    pages.lower_raw[1] = 0x40;
    memcpy(&pages.page00h_raw[1], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.page00h_raw[20], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.page00h_raw[36], REV_BYTES, sizeof(REV_BYTES));
    memcpy(&pages.page00h_raw[38], HIGH_BYTES, sizeof(HIGH_BYTES));
    memcpy(&pages.page00h_raw[54], DATE_BYTES, sizeof(DATE_BYTES));

    openxcvr_status status = openxcvr_decode_cmis_lower_memory(
        pages.lower_raw, sizeof(pages.lower_raw), &pages.lower);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: lower decode failed: %s\n", label, openxcvr_status_string(status));
        return 1;
    }
    status = openxcvr_decode_cmis_page00h_administrative(
        pages.page00h_raw, sizeof(pages.page00h_raw), &pages.page00h);
    if (status != OPENXCVR_OK) {
        fprintf(stderr, "%s: page 00h decode failed: %s\n", label, openxcvr_status_string(status));
        return 1;
    }

    char *json = decode_json(decode_cmis, &pages, label);
    if (json == NULL) {
        return 1;
    }
    int ok = check_document(json, label);
    ok = ok && require_field(json, "vendor_name", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "vendor_pn", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "vendor_rev", REV_ESCAPED, label);
    ok = ok && require_field(json, "vendor_sn", HIGH_BYTES_ESCAPED, label);
    ok = ok && require_field(json, "date_code", DATE_CODE_ESCAPED, label);
    free(json);
    return ok ? 0 : 1;
}

int main(void) {
    int failed = 0;
    failed |= check_sff8636();
    failed |= check_sff8472();
    failed |= check_cmis();
    if (failed) {
        return 1;
    }
    puts("C JSON string escape: high bytes render as \\u00xx in SFF-8636, SFF-8472 and CMIS identity JSON");
    return 0;
}
