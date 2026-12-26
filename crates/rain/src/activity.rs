//! Keeps macOS from slowing Rain down while a command runs.
//!
//! When an app's window is covered, macOS puts the app to sleep, and with it
//! everything it started: a build in a covered terminal runs at a fraction of
//! its speed. Holding an [`Activity`] says there is work going on. The Mac
//! itself may still go to sleep as usual.

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, ns_string};

pub struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

impl Activity {
    pub fn begin() -> Self {
        let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep;
        let reason = ns_string!("A command is running");
        Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, reason))
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: the token came from beginActivityWithOptions and is ended once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}
