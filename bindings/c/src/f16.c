/* CMIS F16 decoding and numeric/wire conversion helpers for observation
 * decoding. Pure C99; enforces ordinary binary64 evaluation. */
#include "observation_internal.h"

#include <float.h>
#include <math.h>
#include <string.h>

/* openxcvr_cmis_f16_to_double promises the binary64 nearest
 * m * 10^(s-24) under round-to-nearest, ties-to-even. That promise holds
 * only under ordinary binary64 evaluation: fast-math transformations and
 * excess precision (FLT_EVAL_METHOD != 0, e.g. x87 80-bit evaluation)
 * can change the rounded result, so the library refuses to build in
 * those modes rather than silently break the conversion contract. */
#if defined(__FAST_MATH__)
#error "openxcvr observation requires ordinary binary64 arithmetic: __FAST_MATH__ (fast-math) can change the F16 conversion's correctly rounded binary64 result (openxcvr_cmis_f16_to_double)"
#endif
#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD != 0
#error "openxcvr observation requires ordinary binary64 arithmetic: FLT_EVAL_METHOD != 0 (excess precision) can change the F16 conversion's correctly rounded binary64 result (openxcvr_cmis_f16_to_double)"
#endif

/* ─── CMIS F16 numeric conversion ────────────────────────────────────── */

/* Exact decimal powers of ten as binary64: 10^k for k in 0..=22 is
 * exactly representable, so m * P10[e] and m / P10[-e] are a single
 * correctly rounded operation each. */
static const double F16_P10[23] = {
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11,
    1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
};

double openxcvr_cmis_f16_to_double(uint16_t code) {
    double m = (double)(code & 0x7ffu);
    int e = (int)(code >> 11) - 24;
    if (e >= 0) {
        return m * F16_P10[e];
    }
    if (e >= -22) {
        return m / F16_P10[-e];
    }
    /* e in -23..=-24: 10^e is not exactly representable. hi is the
     * rounded value and lo the exact error (2^23 resp. 2^24); one fma
     * and a correction term yield the correctly rounded quotient. */
    double hi = (e == -23) ? 1e23 : 1e24;
    double lo = (e == -23) ? 8388608.0 : 16777216.0;
    double q = m / hi;
    double r = fma(-q, hi, m) - q * lo;
    return q + r / hi;
}

/* ─── Wire readers and numeric conversion helpers ────────────────────── */

OPENXCVR_INTERNAL uint16_t openxcvr_priv_read_u16be(const uint8_t *bytes) {
    return (uint16_t)(((uint16_t)bytes[0] << 8) | (uint16_t)bytes[1]);
}

OPENXCVR_INTERNAL uint16_t openxcvr_priv_read_u16le(const uint8_t *bytes) {
    return (uint16_t)((uint16_t)bytes[0] | ((uint16_t)bytes[1] << 8));
}

OPENXCVR_INTERNAL int32_t openxcvr_priv_read_i16be(const uint8_t *bytes) {
    return (int32_t)(int16_t)openxcvr_priv_read_u16be(bytes);
}

OPENXCVR_INTERNAL uint32_t openxcvr_priv_read_u32be(const uint8_t *bytes) {
    return ((uint32_t)bytes[0] << 24) | ((uint32_t)bytes[1] << 16)
        | ((uint32_t)bytes[2] << 8) | (uint32_t)bytes[3];
}

OPENXCVR_INTERNAL float openxcvr_priv_read_f32be(const uint8_t *bytes) {
    const uint32_t raw = openxcvr_priv_read_u32be(bytes);
    float value;
    memcpy(&value, &raw, sizeof(value));
    return value;
}

OPENXCVR_INTERNAL double openxcvr_priv_scaled_lsb(const openxcvr_scaled_lsb_t *lsb) {
    return (double)lsb->num / (double)lsb->den;
}

OPENXCVR_INTERNAL double openxcvr_priv_sign_extend(double raw, uint16_t bits) {
    uint32_t width = bits == 0 ? 1 : bits;
    if (width >= 64) {
        return raw;
    }
    const double sign = (double)(1ull << (width - 1));
    if (raw >= sign) {
        return raw - 2.0 * sign;
    }
    return raw;
}

OPENXCVR_INTERNAL double openxcvr_priv_raw_magnitude(
    const openxcvr_resolved_field_t *entry, uint64_t raw,
    const openxcvr_scaled_lsb_t *lsb
) {
    if (!lsb->is_signed) {
        return (double)raw;
    }
    return openxcvr_priv_sign_extend((double)raw, entry->row->bit_width);
}
