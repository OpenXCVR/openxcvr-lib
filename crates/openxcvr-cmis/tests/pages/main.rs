//! Consolidated CMIS page, revision, and read-planning integration tests.

mod application_advertising_reads;
mod application_records;
mod application_sparse;
mod checksum_recompute;
mod cmis4_programming_reads;
mod cmis4_reserved_decoder_names;
mod cmis53_module_status_passivity;
mod cmis_enum_revision_code_sets;
mod cmis_lower_memory_windows;
mod cmis_page00_reserved_windows;
mod cmis_page01_capability_windows;
mod cmis_page01_remaining_windows;
mod custom_diagnostics_access;
mod dispatch;
mod dispatch_by_rev;
mod fail_closed_revisions;
mod mmap;
mod nad_block_index_width;
mod page01_read_planning;
mod page13_pattern_select_setters;
mod page14h_u64le;
mod page_checksums;
mod rev_gating;
mod round_trip;
mod since_until_coverage;
