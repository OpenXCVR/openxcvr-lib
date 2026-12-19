// Legacy aggregate contract (C5a): the CMIS rejection contract (unknown-major
// and unsupported-minor revisions each carrying their own reason and detail),
// and the SFF-8472 128-byte floor on each aggregate input. Buffers are
// synthetic so this suite does not read the anomalous-revision golden (Task 15
// owns that file once every language emits this detail).
using System.Text.Json;
using Xunit;

namespace OpenXcvr.Transceivers.Tests;

public class LegacyContractTests
{
    [Theory]
    [InlineData(0x05)]
    [InlineData(0xAA)]
    [InlineData(0xFE)]
    public void UnknownMajorReportsExactDetail(int revisionByte)
    {
        var lower = new byte[128];
        lower[1] = (byte)revisionByte;
        var page00h = new byte[128];

        var tree = Decoder.DecodeCmis(lower, page00h);

        Assert.Equal("rejected", tree["decode_status"]);
        var rejection = Assert.IsType<Dictionary<string, object?>>(tree["rejection"]);
        var hex = $"0x{revisionByte:X2}";
        Assert.Equal($"unknown_major_revision: {hex}", rejection["reason"]);
        Assert.Equal(
            $"Lower memory byte 1 = {hex}; unrecognized CMIS major revision (CMIS 5.3 \u00A7 8.2.1).",
            rejection["detail"]);
    }

    [Theory]
    [InlineData(0x31)]
    [InlineData(0x41)]
    [InlineData(0x55)]
    [InlineData(0x5F)]
    public void UnsupportedMinorReportsUnsupportedRevision(int revisionByte)
    {
        var lower = new byte[128];
        lower[1] = (byte)revisionByte;
        var page00h = new byte[128];

        var tree = Decoder.DecodeCmis(lower, page00h);

        Assert.Equal("rejected", tree["decode_status"]);
        var rejection = Assert.IsType<Dictionary<string, object?>>(tree["rejection"]);
        var hex = $"0x{revisionByte:X2}";
        Assert.Equal($"unsupported_revision: {hex}", rejection["reason"]);
        Assert.Equal(
            $"Lower memory byte 1 = {hex}; unsupported CMIS revision.",
            rejection["detail"]);
        Assert.False(tree.ContainsKey("lanes"));
    }

    [Theory]
    [InlineData(0x30, "3.0")]
    [InlineData(0x40, "4.0")]
    [InlineData(0x50, "5.0")]
    public void AdmittedMajorIsNotRejected(int revisionByte, string revision)
    {
        var lower = new byte[128];
        lower[1] = (byte)revisionByte;
        lower[2] = 0x80; // flat memory: do not walk paged application descriptors
        var page00h = new byte[128];

        var tree = Decoder.DecodeCmis(lower, page00h);

        Assert.Equal("ok", tree["decode_status"]);
        Assert.False(tree.ContainsKey("rejection"));
        var module = Assert.IsType<Dictionary<string, object?>>(tree["module"]);
        Assert.Equal(revision, module["cmis_revision"]);
    }

    [Theory]
    [InlineData("a0h", 0)]
    [InlineData("a0h", 1)]
    [InlineData("a0h", 127)]
    [InlineData("a2h", 0)]
    [InlineData("a2h", 1)]
    [InlineData("a2h", 127)]
    public void Sff8472InputShorterThan128IsRejected(string page, int length)
    {
        var varied = new byte[length];
        var other = new byte[256];
        var a0h = page == "a0h" ? varied : other;
        var a2h = page == "a2h" ? varied : other;

        var ex = Assert.Throws<ArgumentException>(() => Decoder.DecodeSff8472(a0h, a2h));
        Assert.Equal($"{page} must be at least 128 bytes, got {length}", ex.Message);
    }

    [Theory]
    [InlineData("a0h", 128)]
    [InlineData("a0h", 255)]
    [InlineData("a2h", 128)]
    [InlineData("a2h", 255)]
    public void Sff8472InputFrom128To255MatchesExplicitZeroPad(string page, int length)
    {
        var varied = page == "a0h" ? AcceptedA0h(length) : AcceptedA2h(length);
        var explicitPad = ExplicitZeroPad(varied);

        var padded = Decoder.PadPage(varied, 256);
        Assert.Equal(256, padded.Length);
        Assert.Equal(explicitPad, padded);

        var fromShort = DecodeVarying(page, varied);
        var fromExplicit = DecodeVarying(page, explicitPad);
        Assert.Equal("ok", fromShort["decode_status"]);
        AssertTreesEqual(fromShort, fromExplicit);
    }

    [Theory]
    [InlineData("a0h", 256)]
    [InlineData("a2h", 256)]
    public void Sff8472InputOf256KeepsExistingHandling(string page, int length)
    {
        var varied = page == "a0h" ? AcceptedA0h(length) : AcceptedA2h(length);
        Assert.Same(varied, Decoder.PadPage(varied, 256));

        var tree = DecodeVarying(page, varied);
        Assert.Equal("ok", tree["decode_status"]);
        Assert.False(tree.ContainsKey("rejection"));
    }

    private static byte[] AcceptedA0h(int length)
    {
        var buf = new byte[length];
        var prefix = Sff8472PaddingTests.ShortA0h();
        Array.Copy(prefix, buf, prefix.Length);
        for (var i = prefix.Length; i < length; i++)
        {
            buf[i] = (byte)(i & 0xFF);
        }
        return buf;
    }

    private static byte[] AcceptedA2h(int length)
    {
        var full = Sff8472PaddingTests.FullA2h();
        var buf = new byte[length];
        Array.Copy(full, buf, Math.Min(length, full.Length));
        return buf;
    }

    private static byte[] ExplicitZeroPad(byte[] src)
    {
        var padded = new byte[256];
        Array.Copy(src, padded, src.Length);
        return padded;
    }

    private static Dictionary<string, object?> DecodeVarying(string page, byte[] varied)
    {
        var a0h = page == "a0h" ? varied : AcceptedA0h(256);
        var a2h = page == "a2h" ? varied : Sff8472PaddingTests.FullA2h();
        return Decoder.DecodeSff8472(a0h, a2h);
    }

    private static void AssertTreesEqual(Dictionary<string, object?> left, Dictionary<string, object?> right)
    {
        using var leftDoc = JsonDocument.Parse(JsonSerializer.Serialize(left));
        using var rightDoc = JsonDocument.Parse(JsonSerializer.Serialize(right));
        var diffs = ParityTests.DeepCompare(leftDoc.RootElement, rightDoc.RootElement);
        Assert.True(diffs.Count == 0, string.Join("\n", diffs));
    }
}
