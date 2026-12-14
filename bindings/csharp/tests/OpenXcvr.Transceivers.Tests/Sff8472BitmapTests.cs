using OpenXcvr.Generated;
using Xunit;

namespace OpenXcvr.Transceivers.Tests;

public class Sff8472BitmapTests
{
    [Fact]
    public void WideBitmapsPreserveUnsignedBytesWithoutReadingNeighbors()
    {
        var buf = new byte[256];
        byte[] signal = { 0x01, 0x02, 0x83, 0x04, 0x05, 0x06, 0xAA, 0xBB };
        signal.CopyTo(buf, 60);
        buf[71] = 0x80;
        buf[74] = 0x01;

        var page = PageA2hDiagnosticsBase.Decode(buf);
        Assert.Equal(0x010283040506L, page.SignalIntegrityControlAdvertisement);
        Assert.Equal(0x80000001L, page.EnhancedControlRegisters);
    }
}
