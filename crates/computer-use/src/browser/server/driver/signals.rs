//! Signal delivery belongs to the process owner. Embedders can forward a
//! notification without installing global handlers in a Rust library.
//! A subscription covers exactly one launch and is never replayed to a
//! browser started after the notification.
use super::Transport;
use anyhow::Result;
use tokio::sync::watch;

/// Which process notifications request a graceful close of an owned launch.
/// Closing the transport or cancelling the owner always takes precedence.
#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(default)]
pub struct LaunchSignals {
    #[serde(rename = "handleSIGINT")]
    pub interrupt: bool,
    #[serde(rename = "handleSIGTERM")]
    pub terminate: bool,
    #[serde(rename = "handleSIGHUP")]
    pub hangup: bool,
}

impl Default for LaunchSignals {
    fn default() -> Self {
        Self {
            interrupt: true,
            terminate: true,
            hangup: true,
        }
    }
}

/// Notification source for one SDK driver. Create a separate source per
/// parent when independent hosts must not interrupt one another's browsers.
#[derive(Clone)]
pub struct DriverSignals {
    interrupt: watch::Sender<()>,
    terminate: watch::Sender<()>,
    hangup: watch::Sender<()>,
}

impl Default for DriverSignals {
    fn default() -> Self {
        Self {
            interrupt: watch::channel(()).0,
            terminate: watch::channel(()).0,
            hangup: watch::channel(()).0,
        }
    }
}

impl DriverSignals {
    /// Deliver an interrupt to launches which opted into SIGINT.
    pub fn interrupt(&self) {
        self.interrupt.send_replace(());
    }
    /// Deliver a termination request to launches which opted into SIGTERM.
    pub fn terminate(&self) {
        self.terminate.send_replace(());
    }
    /// Deliver a terminal hangup to launches which opted into SIGHUP.
    pub fn hangup(&self) {
        self.hangup.send_replace(());
    }

    /// Run a trusted local SDK driver. Forward signals from another
    /// future or thread. No signal ever closes an externally attached
    /// browser or ends a sibling's SDK connection.
    pub async fn serve(
        &self,
        stream: impl Transport,
        grants: Vec<crate::browser::android::AndroidOptions>,
    ) -> Result<()> {
        super::drive(stream, grants, self).await
    }
    /// Subscribe now to future notifications for one launched application.
    /// Retain the source for as long as its owning server is alive.
    pub fn closing(&self, policy: LaunchSignals) -> futures_util::future::BoxFuture<'static, ()> {
        let mut interrupt = self.interrupt.subscribe();
        let mut terminate = self.terminate.subscribe();
        let mut hangup = self.hangup.subscribe();
        Box::pin(async move {
            tokio::select! {
                _=interrupt.changed(),if policy.interrupt=>{},
                _=terminate.changed(),if policy.terminate=>{},
                _=hangup.changed(),if policy.hangup=>{},
                // All three options can be disabled. EOF and the owner's
                // cancellation still unwind the normal driver path.
                _=std::future::pending::<()>()=>{},
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn each_launch_observes_only_its_own_future_signals() {
        let source = DriverSignals::default();
        let other = DriverSignals::default();
        let one = source.closing(LaunchSignals::default());
        let mut two = source.closing(serde_json::from_str(r#"{"handleSIGINT":false}"#).unwrap());
        source.interrupt();
        assert!(one.now_or_never().is_some());
        assert!(two.as_mut().now_or_never().is_none());
        assert!(
            source
                .closing(LaunchSignals::default())
                .now_or_never()
                .is_none()
        );
        other.terminate();
        assert!(two.as_mut().now_or_never().is_none());
        source.hangup();
        assert!(two.now_or_never().is_some());
    }
}
