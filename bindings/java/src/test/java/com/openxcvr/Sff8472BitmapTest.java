package com.openxcvr;

import static org.junit.jupiter.api.Assertions.assertEquals;

import com.openxcvr.generated.PageA2hDiagnosticsBase;
import org.junit.jupiter.api.Test;

class Sff8472BitmapTest {
    @Test
    void wideBitmapsPreserveUnsignedBytesWithoutReadingNeighbors() {
        byte[] buf = new byte[256];
        byte[] signal = {0x01, 0x02, (byte) 0x83, 0x04, 0x05, 0x06, (byte) 0xAA, (byte) 0xBB};
        System.arraycopy(signal, 0, buf, 60, signal.length);
        buf[71] = (byte) 0x80;
        buf[74] = 0x01;

        PageA2hDiagnosticsBase page = PageA2hDiagnosticsBase.decode(buf);
        assertEquals(0x010283040506L, page.signalIntegrityControlAdvertisement);
        assertEquals(0x80000001L, page.enhancedControlRegisters);
    }
}
