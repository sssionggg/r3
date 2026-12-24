#![forbid(unsafe_code)]

//! Whether an agent can run on the server right now, and what to say when it can't.

use super::ServerProvider;

/// How an agent stands on the server, as its last check there found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderHealth {
    Ready,
    /// The server has not looked yet.
    Checking,
    /// Installed, and only using it shows whether it's signed in.
    SignInUnchecked,
    NeedsAttention,
    SignedOut,
    NotInstalled,
    Unavailable,
    Disabled,
}

impl ProviderHealth {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Checking => "Checking…",
            Self::SignInUnchecked => "Sign-in not checked",
            Self::NeedsAttention => "Needs attention",
            Self::SignedOut => "Signed out",
            Self::NotInstalled => "Not installed",
            Self::Unavailable => "Unavailable",
            Self::Disabled => "Turned off",
        }
    }

    /// Whether a message to it is bound to fail.
    pub fn cannot_run(self) -> bool {
        matches!(
            self,
            Self::SignedOut | Self::NotInstalled | Self::Unavailable | Self::Disabled
        )
    }

    /// Whether there is something for the user to look at.
    pub fn is_problem(self) -> bool {
        self.cannot_run() || self == Self::NeedsAttention
    }
}

impl ServerProvider {
    pub fn health(&self) -> ProviderHealth {
        let status = self.status.as_deref().unwrap_or("ready");
        let auth = self.auth.as_ref().map_or("", |a| a.status.as_str());
        if self.enabled == Some(false) || status == "disabled" {
            return ProviderHealth::Disabled;
        }
        if self.availability.as_deref() == Some("unavailable") {
            return ProviderHealth::Unavailable;
        }
        if self.installed == Some(false) {
            // An ACP agent that isn't set up says the same as one that is still being checked.
            let unknown = status == "warning" && auth == "unknown" && self.driver != "acpRegistry";
            return if unknown { ProviderHealth::Checking } else { ProviderHealth::NotInstalled };
        }
        if auth == "unauthenticated" {
            return ProviderHealth::SignedOut;
        }
        match status {
            "error" => ProviderHealth::Unavailable,
            // Its check looks at the installation, not at the Google account.
            "warning" if self.driver == "antigravity" && auth == "unknown" && self.signs_in_with_google() => {
                ProviderHealth::SignInUnchecked
            }
            "warning" => ProviderHealth::NeedsAttention,
            _ => ProviderHealth::Ready,
        }
    }

    fn signs_in_with_google(&self) -> bool {
        self.auth
            .as_ref()
            .and_then(|a| a.kind.as_deref())
            .is_none_or(|kind| matches!(kind, "oauth-personal" | "oauth-business"))
    }

    /// What is wrong with it, in the server's words where it gave any. `None` when nothing is.
    pub fn problem(&self) -> Option<String> {
        let health = self.health();
        if !health.is_problem() {
            return None;
        }
        let said = [&self.unavailable_reason, &self.message]
            .into_iter()
            .flatten()
            .map(|said| said.trim())
            .find(|said| !said.is_empty());
        if let Some(said) = said {
            return Some(said.to_owned());
        }
        let name = self.label();
        Some(match health {
            ProviderHealth::SignedOut => {
                format!("{name} is signed out on the server. Sign in there, then refresh.")
            }
            ProviderHealth::NotInstalled => format!("The server didn’t find {name}."),
            ProviderHealth::Disabled => format!("{name} is turned off in the server’s settings."),
            ProviderHealth::NeedsAttention => {
                format!("The server couldn’t fully check {name}, so it may not work.")
            }
            _ => format!("{name} failed its check on the server."),
        })
    }

    /// What to warn about where its models are offered. A check that failed once after a good one
    /// says nothing yet.
    pub fn picker_problem(&self) -> Option<(ProviderHealth, String)> {
        let retained = self.models_retained == Some(true) && self.health() != ProviderHealth::SignedOut;
        self.problem().filter(|_| !retained).map(|why| (self.health(), why))
    }
}
