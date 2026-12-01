use crate::{
    adapter::{Cdb, CdbCommand},
    error::CmisError,
};

use super::{CmisModule, CmisTransport};

impl<T: CmisTransport> CmisModule<T> {
    /// Send a typed CDB command, gated by the module's detected revision.
    /// Wraps [`Cdb::send_checked`] with the frozen `detected_rev`, so a command
    /// newer than the module is refused with
    /// [`CmisError::Cdb`]`(`[`crate::CdbError::UnsupportedInRev`]`)` before any
    /// I/O.
    pub fn cdb_send<C>(
        &self,
        request: &C::Request,
        max_polls: u32,
    ) -> Result<C::Response, CmisError>
    where
        C: CdbCommand,
    {
        Ok(Cdb::send_checked::<C, T>(
            &mut *self.transport.borrow_mut(),
            request,
            self.ctx.detected_rev,
            max_polls,
        )?)
    }
}
