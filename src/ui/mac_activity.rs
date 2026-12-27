//! Keep the live receive path responsive when a user switches to an MCP client.
//! Never inhibit display or system idle sleep. The main thread owns the token.
use objc2::{
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

pub(super) struct MirrorActivity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

impl MirrorActivity {
    pub(super) fn begin() -> Self {
        Self(
            NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                &NSString::from_str("LumaPort live screen mirroring"),
            ),
        )
    }
}

impl Drop for MirrorActivity {
    fn drop(&mut self) {
        // SAFETY: the private token is always obtained from beginActivity
        // above, retained by one owner and ended once on that owner's drop.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) }
    }
}
