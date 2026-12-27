//! Failure policy shared by the agents that register with a system service over a shell-owned bus
//! pump: the `BlueZ` pairing agent and the polkit authentication agent. Each sends its registration
//! call without waiting, settles the reply on the reactor, and hands a failure to this policy.

use flamewm_api::{FlameError, FlameResult};

/// What a registration failure does. Both policies log it; they differ in whether the shell redials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnRegisterFailure {
    /// First connect. The agent stays quiet on this connection and the shell does not redial. The
    /// `BlueZ` and polkit agents both re-register later through their owner-change match.
    Stay,
    /// Reconnect. The error is returned from `on_ready`, so the shell's bus source fails and the
    /// redial chain tries again.
    Redial,
}

impl OnRegisterFailure {
    /// Logs the failed registration (`Stay`) or returns it as an error (`Redial`). `agent` names the
    /// agent in the message.
    ///
    /// # Errors
    /// Returns the registration failure under `Redial`.
    pub fn report(self, agent: &str, reason: String) -> FlameResult<()> {
        match self {
            Self::Stay => {
                eprintln!("flamewm-integrations-linux: {agent} not registered: {reason}");
                Ok(())
            }
            Self::Redial => Err(FlameError::unavailable(format!(
                "{agent} not registered: {reason}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stay_logs_a_failed_registration_and_redial_returns_it() {
        assert!(
            OnRegisterFailure::Stay
                .report("polkit agent", "refused".to_owned())
                .is_ok()
        );
        let error = OnRegisterFailure::Redial
            .report("polkit agent", "refused".to_owned())
            .expect_err("a redial returns the failure");
        assert!(error.message.contains("refused"), "{}", error.message);
        assert!(error.message.contains("polkit agent"), "{}", error.message);
    }
}
