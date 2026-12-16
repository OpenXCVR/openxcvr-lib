package com.openxcvr;

import java.util.Arrays;
import java.util.List;
import java.util.Map;

/**
 * JDK-only checks for the authorized legacy binding contract: the shared
 * unknown-major CMIS detail, unchanged rejection fields, admitted revisions,
 * and an independent 128-byte floor on each SFF-8472 aggregate input.
 *
 * <p>No JUnit. {@link #assertContract()} throws {@link AssertionError}.
 * {@code main} is the direct verify entry; {@code ParityTest} calls the same
 * method so Maven and Gradle run it too. Synthetic buffers only — this does
 * not read the anomalous CMIS golden.
 */
public final class LegacyContractSmoke {

    private LegacyContractSmoke() {}

    public static void main(String[] args) {
        assertContract();
    }

    /** Callable contract check. Throws {@link AssertionError} on failure. */
    public static void assertContract() {
        assertUnknownMajor(0xAA);
        assertUnknownMajor(0xFE);
        assertUnknownMajor(0x05);
        assertAdmitted(0x30, "3.0");
        assertAdmitted(0x40, "4.0");
        assertAdmitted(0x53, "5.3");
        assertSff8472Lengths();
    }

    private static void assertUnknownMajor(int revisionByte) {
        byte[] lower = new byte[128];
        byte[] page00h = new byte[128];
        lower[1] = (byte) revisionByte;
        Map<String, Object> out = Openxcvr.decodeCmis(lower, page00h, null, null);
        String hex = String.format("0x%02X", revisionByte & 0xFF);
        eq("rejected", out.get("decode_status"), "decode_status " + hex);
        if (!(out.get("rejection") instanceof Map)) {
            throw new AssertionError("rejection missing for " + hex + ": " + out);
        }
        @SuppressWarnings("unchecked")
        Map<String, Object> rejection = (Map<String, Object>) out.get("rejection");
        eq("unknown_major_revision: " + hex, rejection.get("reason"), "reason " + hex);
        String detail =
                "Lower memory byte 1 = "
                        + hex
                        + "; unrecognized CMIS major revision (CMIS 5.3 § 8.2.1).";
        eq(detail, rejection.get("detail"), "detail " + hex);
        if (String.valueOf(rejection.get("detail")).toLowerCase().contains("fboss")) {
            throw new AssertionError("detail still names the test corpus for " + hex);
        }
    }

    private static void assertAdmitted(int revisionByte, String revision) {
        byte[] lower = new byte[128];
        byte[] page00h = new byte[128];
        lower[1] = (byte) revisionByte;
        Map<String, Object> out = Openxcvr.decodeCmis(lower, page00h, null, null);
        eq("ok", out.get("decode_status"), "admitted " + revision);
        if (!(out.get("module") instanceof Map)) {
            throw new AssertionError("module missing for admitted " + revision);
        }
        @SuppressWarnings("unchecked")
        Map<String, Object> module = (Map<String, Object>) out.get("module");
        eq(revision, module.get("cmis_revision"), "cmis_revision " + revision);
    }

    private static void assertSff8472Lengths() {
        byte[] fullA0 = patterned(256, 0x11);
        byte[] fullA2 = patterned(256, 0x51);
        expectNullPointer(() -> Openxcvr.decodeSff8472(null, fullA2), "a0h");
        expectNullPointer(() -> Openxcvr.decodeSff8472(fullA0, null), "a2h");
        for (int length : new int[] {0, 1, 127}) {
            expectShort(patterned(length, 0x11), fullA2, "a0h", length);
            expectShort(fullA0, patterned(length, 0x51), "a2h", length);
        }
        for (int length : new int[] {128, 255}) {
            byte[] shortA0 = patterned(length, 0x21);
            eqMaps(
                    Openxcvr.decodeSff8472(zeroPad256(shortA0), fullA2),
                    Openxcvr.decodeSff8472(shortA0, fullA2),
                    "a0h zero-pad " + length);
            byte[] shortA2 = patterned(length, 0x61);
            eqMaps(
                    Openxcvr.decodeSff8472(fullA0, zeroPad256(shortA2)),
                    Openxcvr.decodeSff8472(fullA0, shortA2),
                    "a2h zero-pad " + length);
        }
        Map<String, Object> both256 =
                Openxcvr.decodeSff8472(fullA0, fullA2);
        eq("ok", both256.get("decode_status"), "256 decode_status");
        eqMaps(
                both256,
                Openxcvr.decodeSff8472(Arrays.copyOf(fullA0, 256), Arrays.copyOf(fullA2, 256)),
                "256-byte inputs");
        // 256+ keeps the existing path: bytes past 256 are not a new rejection
        // and do not change the decoded 256-byte image.
        byte[] longA0 = Arrays.copyOf(fullA0, 300);
        longA0[256] = (byte) 0x5A;
        longA0[299] = (byte) 0xA5;
        byte[] longA2 = Arrays.copyOf(fullA2, 300);
        longA2[256] = (byte) 0xA5;
        longA2[299] = (byte) 0x5A;
        eqMaps(both256, Openxcvr.decodeSff8472(longA0, fullA2), "a0h 300");
        eqMaps(both256, Openxcvr.decodeSff8472(fullA0, longA2), "a2h 300");
    }

    private static void expectShort(byte[] a0h, byte[] a2h, String name, int length) {
        try {
            Openxcvr.decodeSff8472(a0h, a2h);
        } catch (IllegalArgumentException ex) {
            String expected = name + " must be at least 128 bytes, got " + length;
            if (!expected.equals(ex.getMessage())) {
                throw new AssertionError(
                        "short " + name + " (" + length + ") message: [" + ex.getMessage() + "]",
                        ex);
            }
            return;
        } catch (RuntimeException ex) {
            throw new AssertionError(
                    "short "
                            + name
                            + " ("
                            + length
                            + ") threw "
                            + ex.getClass().getName()
                            + ": "
                            + ex.getMessage(),
                    ex);
        }
        throw new AssertionError("short " + name + " (" + length + " bytes) was accepted");
    }

    private static void expectNullPointer(Runnable call, String name) {
        try {
            call.run();
        } catch (NullPointerException ex) {
            return;
        } catch (RuntimeException ex) {
            throw new AssertionError(
                    "null " + name + " threw " + ex.getClass().getName() + " instead of NullPointerException",
                    ex);
        }
        throw new AssertionError("null " + name + " was accepted");
    }

    /** Distinct prefix so padding equality is not an all-zero coincidence. */
    private static byte[] patterned(int length, int seed) {
        byte[] buf = new byte[length];
        for (int i = 0; i < length; i++) {
            buf[i] = (byte) ((seed + i * 17) & 0xFF);
        }
        return buf;
    }

    /** Explicit 256-byte image: the supplied prefix, then zeros. */
    private static byte[] zeroPad256(byte[] src) {
        byte[] out = new byte[256];
        System.arraycopy(src, 0, out, 0, src.length);
        return out;
    }

    private static void eq(Object expected, Object actual, String label) {
        if ((expected == null) != (actual == null) || (expected != null && !expected.equals(actual))) {
            throw new AssertionError(label + ": expected [" + expected + "] got [" + actual + "]");
        }
    }

    private static void eqMaps(Map<String, Object> expected, Map<String, Object> actual, String label) {
        String diff = diff(expected, actual, label.isEmpty() ? "<root>" : label);
        if (diff != null) {
            throw new AssertionError(diff);
        }
    }

    private static String diff(Object expected, Object actual, String path) {
        if (expected == null || actual == null) {
            if (expected != actual) {
                return path + ": expected " + expected + " got " + actual;
            }
            return null;
        }
        if (expected instanceof Map && actual instanceof Map) {
            Map<?, ?> exp = (Map<?, ?>) expected;
            Map<?, ?> act = (Map<?, ?>) actual;
            if (!exp.keySet().equals(act.keySet())) {
                return path + ": keys expected " + exp.keySet() + " got " + act.keySet();
            }
            for (Object key : exp.keySet()) {
                String child = diff(exp.get(key), act.get(key), path + "." + key);
                if (child != null) {
                    return child;
                }
            }
            return null;
        }
        if (expected instanceof List && actual instanceof List) {
            List<?> exp = (List<?>) expected;
            List<?> act = (List<?>) actual;
            if (exp.size() != act.size()) {
                return path + ": length expected " + exp.size() + " got " + act.size();
            }
            for (int i = 0; i < exp.size(); i++) {
                String child = diff(exp.get(i), act.get(i), path + "[" + i + "]");
                if (child != null) {
                    return child;
                }
            }
            return null;
        }
        if (!expected.equals(actual)) {
            return path + ": expected " + expected + " got " + actual;
        }
        return null;
    }
}
