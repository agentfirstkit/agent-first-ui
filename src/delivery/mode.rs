use serde::{Serialize, Serializer};

use crate::{Error, Result};

/// One of the three ways a session reaches a person.
///
/// A closed set on purpose: three words a Provider's own `--mode` flag can
/// reuse verbatim. A
/// Provider that needs a second axis — which network a listener binds,
/// which of several tools to run — needs a second flag, not a fourth
/// variant here; reusing this one to mean two things at once is how a runner
/// ends up needing a compatibility matrix instead of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiDeliveryMode {
    /// A local, isolated browser window. Never expires: the window is the
    /// bound.
    Window,
    /// An AFUI-owned page another device can open directly. The Provider must
    /// opt into this network exposure by building its plan with
    /// [`crate::UiDeliveryPlan::resolve_allowing_link`], but never chooses its
    /// lifetime: AFUI applies the same attention policy and warning grace used
    /// by `afui host serve`.
    Link,
    /// Hosted: registered only, with no window opened and no address advertised.
    /// Reached later through `afui host open` or `afui host serve`,
    /// whose own attention policy bounds the view rather than the credential
    /// itself expiring.
    Hosted,
}

impl UiDeliveryMode {
    /// Parse one of the three delivery words.
    ///
    /// Anything else is an error naming all three, rather than a `None` that
    /// looks the same as "not specified" — a caller resolving `--mode`
    /// against this needs to tell "the person typed something wrong" from
    /// "the person typed nothing" apart.
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "window" => Ok(Self::Window),
            "link" => Ok(Self::Link),
            "hosted" => Ok(Self::Hosted),
            other => Err(Error::InvalidDeliveryMode {
                value: other.to_owned(),
            }),
        }
    }

    /// The word this mode is spelled with, which is the same word
    /// [`Self::parse`] reads.
    ///
    /// A Provider that reports which delivery a run used — in an event, a log
    /// line, a status field — says it with this rather than a word of its own,
    /// so the name a person types and the name they read back are one name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Link => "link",
            Self::Hosted => "hosted",
        }
    }

    /// What actually happened, in one sentence a person can read.
    ///
    /// Purely factual, and deliberately not an instruction: whether the
    /// sentence belongs in a ready event, a log line, or nowhere is the
    /// Provider's call, and so is any domain wording around it. It exists
    /// because the alternative — every Provider writing its own three-armed
    /// match over the same three facts — is how "the window is open" and "a
    /// window was opened" end up meaning the same thing in two tools.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Window => "a browser window is open on this machine",
            Self::Link => "the page is reachable from this machine's network at the link URL",
            Self::Hosted => {
                "the session is registered for a host to present; open it with `afui host open` or reach it \
                 through `afui host serve`"
            }
        }
    }

    /// The two deliveries every Provider offers without opting into any
    /// network exposure — the set [`crate::UiDeliveryPlan::resolve`] resolves
    /// within. Named here so a refusal can list what *is* on offer using the
    /// same words a person types back.
    #[cfg(feature = "web")]
    pub(crate) const LOCAL_ONLY: [Self; 2] = [Self::Window, Self::Hosted];

    /// Read hosted delivery from the registry selected by the launch file.
    pub fn from_env() -> Result<Option<Self>> {
        Ok(crate::UiLaunchFile::from_env()?
            .filter(|launch| {
                launch.provider_host.is_some() || launch.sessions_directory_path.is_some()
            })
            .map(|_| Self::Hosted))
    }

    /// Resolve explicit delivery, then registration in the launch file, then a window.
    pub fn resolve(explicit: Option<Self>) -> Result<Self> {
        Self::resolve_launch(explicit, crate::UiLaunchFile::from_env()?.as_ref())
    }

    pub(super) fn resolve_launch(
        explicit: Option<Self>,
        launch: Option<&crate::UiLaunchFile>,
    ) -> Result<Self> {
        let mode = explicit.unwrap_or_else(|| {
            if launch.is_some_and(|file| {
                file.provider_host.is_some() || file.sessions_directory_path.is_some()
            }) {
                Self::Hosted
            } else {
                Self::Window
            }
        });
        if mode != Self::Hosted && launch.is_some_and(|file| file.hosted_transport.is_some()) {
            return Err(Error::DeliveryModeNotOffered {
                requested: mode,
                offered: &[Self::Hosted],
            });
        }
        Ok(mode)
    }
}

/// Serialized as the word, so a Provider that puts a resolved mode straight
/// into an event gets the same spelling a person can type back — rather than
/// a variant name that only matches by accident.
impl Serialize for UiDeliveryMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ENV_LOCK as TEST_LOCK;

    #[cfg(feature = "web")]
    fn session_launch() -> crate::UiLaunchFileHandle {
        let launch = crate::UiLaunchFile {
            sessions_directory_path: Some(std::env::temp_dir()),
            ..Default::default()
        }
        .write_temporary()
        .unwrap();
        // SAFETY: serialised by TEST_LOCK.
        unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, launch.path()) };
        launch
    }

    fn clear_env() {
        // SAFETY: serialised by TEST_LOCK.
        unsafe { std::env::remove_var(crate::LAUNCH_FILE_ENV) };
    }

    #[test]
    fn parse_accepts_only_the_three_words() {
        assert_eq!(
            UiDeliveryMode::parse("window").unwrap(),
            UiDeliveryMode::Window
        );
        assert_eq!(UiDeliveryMode::parse("link").unwrap(), UiDeliveryMode::Link);
        assert_eq!(
            UiDeliveryMode::parse("hosted").unwrap(),
            UiDeliveryMode::Hosted
        );
        let error = UiDeliveryMode::parse("lan").unwrap_err().to_string();
        assert!(error.contains("window"), "{error}");
        assert!(error.contains("link"), "{error}");
        assert!(error.contains("hosted"), "{error}");
    }

    /// The word a Provider reports is the word a person can type back.
    #[test]
    fn every_mode_spells_itself_as_the_word_that_parses_to_it() {
        for mode in [
            UiDeliveryMode::Window,
            UiDeliveryMode::Link,
            UiDeliveryMode::Hosted,
        ] {
            assert_eq!(UiDeliveryMode::parse(mode.as_str()).unwrap(), mode);
        }
    }

    /// The one-line description is a fact, not a word a person types back:
    /// each mode has its own, and none of them is the bare mode word.
    #[test]
    fn every_mode_describes_itself_distinctly() {
        let mut seen = std::collections::HashSet::new();
        for mode in [
            UiDeliveryMode::Window,
            UiDeliveryMode::Link,
            UiDeliveryMode::Hosted,
        ] {
            let description = mode.description();
            assert!(!description.is_empty());
            assert!(seen.insert(description), "{description} repeated");
        }
    }

    /// A mode in an event is the same word a person types, not a variant name.
    #[test]
    fn a_mode_serializes_as_the_word_it_parses_from() {
        assert_eq!(
            serde_json::to_string(&UiDeliveryMode::Hosted).unwrap(),
            "\"hosted\""
        );
    }

    #[test]
    fn an_unset_env_var_resolves_to_none_not_an_error() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        clear_env();
        assert_eq!(UiDeliveryMode::from_env().unwrap(), None);
    }

    #[test]
    fn an_invalid_launch_file_path_is_rejected() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        // SAFETY: serialised by TEST_LOCK.
        unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, "") };
        let result = UiDeliveryMode::from_env();
        clear_env();
        assert!(matches!(result, Err(Error::LaunchFileInvalid(_))));
    }

    #[test]
    #[cfg(feature = "web")]
    fn resolve_prefers_the_explicit_mode_over_the_environment() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _launch = session_launch();
        let mode = UiDeliveryMode::resolve(Some(UiDeliveryMode::Window)).unwrap();
        clear_env();
        assert_eq!(mode, UiDeliveryMode::Window);
    }

    #[test]
    #[cfg(feature = "web")]
    fn resolve_falls_back_to_the_environment_when_nothing_explicit_was_given() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let _launch = session_launch();
        let mode = UiDeliveryMode::resolve(None).unwrap();
        clear_env();
        assert_eq!(mode, UiDeliveryMode::Hosted);
    }

    #[test]
    fn resolve_defaults_to_window_when_nothing_was_said_at_all() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        clear_env();
        let mode = UiDeliveryMode::resolve(None).unwrap();
        assert_eq!(mode, UiDeliveryMode::Window);
    }

    #[test]
    fn resolve_propagates_a_launch_file_error() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        // SAFETY: serialised by TEST_LOCK.
        unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, "") };
        let result = UiDeliveryMode::resolve(None);
        clear_env();
        assert!(matches!(result, Err(Error::LaunchFileInvalid(_))));
    }
}
