use openxcvr_cmis::generated::{v5_3, v5_4};

#[test]
fn page_18h_setters_and_decoders_use_the_revision_width() {
    use v5_3::CmisPage18hControlSetExtension as Page53;
    use v5_4::CmisPage18hControlSetExtension as Page54;

    for value in [0x10, 0x7f, 0xfe] {
        let mut old = [0xa5; 128];
        let mut new = old;
        for lane in 0..8 {
            Page53::set_scs0_nad_block_index(&mut old, lane, value).unwrap();
            Page53::set_scs1_nad_block_index(&mut old, lane, value).unwrap();
            Page54::set_scs0_nad_block_index(&mut new, lane, value).unwrap();
            Page54::set_scs1_nad_block_index(&mut new, lane, value).unwrap();
        }
        assert_eq!(old[..16], [0xa0 | (value & 0x0f); 16]);
        assert_eq!(new[..16], [value; 16]);
        assert_eq!(old[16..], [0xa5; 112]);
        assert_eq!(new[16..], [0xa5; 112]);
        let decoded = Page53::decode(&old);
        assert_eq!(decoded.scs0_nad_block_index, [value & 0x0f; 8]);
        assert_eq!(decoded.scs1_nad_block_index, [value & 0x0f; 8]);
        let decoded = Page54::decode(&new);
        assert_eq!(decoded.scs0_nad_block_index, [value; 8]);
        assert_eq!(decoded.scs1_nad_block_index, [value; 8]);
    }
}

#[test]
fn page_19h_decodes_supplied_eight_bit_nad_indices() {
    for value in [0x10, 0x7f, 0xfe] {
        let mut buf = [0; 128];
        buf[16..24].fill(value);
        let decoded = v5_4::CmisPage19hStatusExtension::decode(&buf);
        assert_eq!(decoded.acs_nad_block_index, [value; 8]);
    }
}
