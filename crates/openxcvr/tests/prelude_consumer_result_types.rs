//! Regression: the prelude alone must resolve every consumer-facing return
//! type of the re-exported `Module` trait surface. Before the fix,
//! `use openxcvr::prelude::*;` omitted `ChecksumStatus`, `Application` and
//! `ModuleState`, so a consumer writing
//! `fn f(m: &UnifiedModule) -> Result<ChecksumStatus, ModuleError>` failed
//! name resolution.

use openxcvr::prelude::*;

#[test]
fn prelude_resolves_module_consumer_result_types() {
    fn checksums(m: &UnifiedModule) -> Result<ChecksumStatus, ModuleError> {
        m.checksums()
    }
    fn applications(m: &UnifiedModule) -> Result<Vec<Application>, ModuleError> {
        m.applications()
    }
    fn module_state(m: &UnifiedModule) -> Result<ModuleState, ModuleError> {
        m.module_state()
    }
    // `Rev::family` is public on the re-exported `Rev`, so `Family` is
    // consumer-facing for the revision APIs.
    fn family_of(rev: Rev) -> Family {
        rev.family
    }
    let _ = (checksums, applications, module_state, family_of);
}

#[test]
fn prelude_resolves_unified_front_door_types() {
    fn from_path(path: &std::path::Path, options: OpenOptions) -> Result<Xcvr, XcvrError> {
        open_path(path, options)
    }
    fn from_bytes(bytes: Bytes<'_>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
        open_bytes(bytes, options)
    }
    fn summary(module: &mut Xcvr) -> Result<Summary, XcvrError> {
        module.summary()
    }
    fn front_door(
        values: (
            Applications,
            Area,
            Concept,
            Health,
            Identity,
            LatchedFlags,
            Media,
            Readings,
            Standard,
            Status,
            Summary,
        ),
    ) -> (
        Applications,
        Area,
        Concept,
        Health,
        Identity,
        LatchedFlags,
        Media,
        Readings,
        Standard,
        Status,
        Summary,
    ) {
        values
    }
    fn vocabulary(
        values: (
            Connector,
            DataPathState,
            Dbm,
            HealthVerdict,
            MediaType,
            NamedValue,
            TrippedBound,
            UnifiedModuleState,
            Value,
        ),
    ) -> (
        Connector,
        DataPathState,
        Dbm,
        HealthVerdict,
        MediaType,
        NamedValue,
        TrippedBound,
        UnifiedModuleState,
        Value,
    ) {
        values
    }
    fn lane(value: Lane<f64>) -> Lane<f64> {
        value
    }
    fn request_and_step(request: ReadRequest, step: Step) -> (ReadRequest, Step) {
        (request, step)
    }
    fn pure_support(
        capability: Capability,
        support: Support,
        reason: Reason,
    ) -> (Capability, Support, Reason) {
        (capability, support, reason)
    }
    fn i2c_source(source: I2cSource) -> I2cSource {
        source
    }
    fn page(page: Page) -> Page {
        page
    }
    fn underneath<'a>(
        values: (
            FamilyAccess<'a>,
            FamilyModule<'a>,
            FieldData,
            FieldLocation,
            FieldReading,
            LeftOut,
            PageSet,
            RawPage,
            UnresolvedPage,
            UnresolvedReason,
            WriteOnlyBits,
        ),
    ) -> (
        FamilyAccess<'a>,
        FamilyModule<'a>,
        FieldData,
        FieldLocation,
        FieldReading,
        LeftOut,
        PageSet,
        RawPage,
        UnresolvedPage,
        UnresolvedReason,
        WriteOnlyBits,
    ) {
        values
    }
    fn error_kind(kind: ErrorKind) -> ErrorKind {
        kind
    }
    let _ = (
        from_path,
        from_bytes,
        summary,
        front_door,
        vocabulary,
        lane,
        request_and_step,
        pure_support,
        i2c_source,
        page,
        underneath,
        error_kind,
    );
}

mod crate_root {
    use openxcvr::{
        open_bytes, open_path, Applications, Area, Bytes, Capability, Concept, Connector,
        DataPathState, Dbm, ErrorKind, FamilyAccess, FamilyModule, FieldData, FieldLocation,
        FieldReading, Health, HealthVerdict, I2cSource, Identity, Lane, LatchedFlags, LeftOut,
        Media, MediaType, NamedValue, OpenOptions, Page, PageSet, RawPage, ReadRequest, Readings,
        Reason, Standard, Status, Step, Summary, Support, TrippedBound, UnifiedModuleState,
        UnresolvedPage, UnresolvedReason, Value, WriteOnlyBits, Xcvr, XcvrError,
    };

    #[test]
    fn crate_root_resolves_unified_front_door_types() {
        fn from_path(path: &std::path::Path, options: OpenOptions) -> Result<Xcvr, XcvrError> {
            open_path(path, options)
        }
        fn from_bytes(bytes: Bytes<'_>, options: OpenOptions) -> Result<Xcvr, XcvrError> {
            open_bytes(bytes, options)
        }
        fn summary(module: &mut Xcvr) -> Result<Summary, XcvrError> {
            module.summary()
        }
        fn front_door(
            values: (
                Applications,
                Area,
                Concept,
                Health,
                Identity,
                LatchedFlags,
                Media,
                Readings,
                Standard,
                Status,
                Summary,
                UnifiedModuleState,
            ),
        ) -> (
            Applications,
            Area,
            Concept,
            Health,
            Identity,
            LatchedFlags,
            Media,
            Readings,
            Standard,
            Status,
            Summary,
            UnifiedModuleState,
        ) {
            values
        }
        fn vocabulary(
            values: (
                Connector,
                DataPathState,
                Dbm,
                HealthVerdict,
                MediaType,
                NamedValue,
                TrippedBound,
                Value,
            ),
        ) -> (
            Connector,
            DataPathState,
            Dbm,
            HealthVerdict,
            MediaType,
            NamedValue,
            TrippedBound,
            Value,
        ) {
            values
        }
        fn lane(value: Lane<f64>) -> Lane<f64> {
            value
        }
        fn request_and_step(request: ReadRequest, step: Step) -> (ReadRequest, Step) {
            (request, step)
        }
        fn pure_support(
            capability: Capability,
            support: Support,
            reason: Reason,
        ) -> (Capability, Support, Reason) {
            (capability, support, reason)
        }
        fn i2c_source(source: I2cSource) -> I2cSource {
            source
        }
        fn page(page: Page) -> Page {
            page
        }
        fn underneath<'a>(
            values: (
                FamilyAccess<'a>,
                FamilyModule<'a>,
                FieldData,
                FieldLocation,
                FieldReading,
                LeftOut,
                PageSet,
                RawPage,
                UnresolvedPage,
                UnresolvedReason,
                WriteOnlyBits,
            ),
        ) -> (
            FamilyAccess<'a>,
            FamilyModule<'a>,
            FieldData,
            FieldLocation,
            FieldReading,
            LeftOut,
            PageSet,
            RawPage,
            UnresolvedPage,
            UnresolvedReason,
            WriteOnlyBits,
        ) {
            values
        }
        fn error_kind(kind: ErrorKind) -> ErrorKind {
            kind
        }
        let _ = (
            from_path,
            from_bytes,
            summary,
            front_door,
            vocabulary,
            lane,
            request_and_step,
            pure_support,
            i2c_source,
            page,
            underneath,
            error_kind,
        );
    }
}
