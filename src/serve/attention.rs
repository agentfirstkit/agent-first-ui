//! One lifecycle for every AFUI-owned remote page.
//!
//! A local window ends when the person closes it. A remote page has no such
//! physical bound: a phone can lock, a tab can disappear into the background,
//! and neither event closes the underlying session. AFUI therefore owns one
//! attention clock for both direct `link` delivery and `afui host serve`.
//! The clock warns first, while the page remains fully usable, and only then
//! makes that remote view unavailable.

use crate::{Result, UiSettings};
use std::{
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

pub(crate) fn configured_browser_binary() -> Result<Option<PathBuf>> {
    Ok(UiSettings::load_global()?.browser_binary_path)
}

/// When an unattended AFUI page lapses, and how long it warns first.
///
/// This policy belongs to the delivery layer rather than to any Provider. A
/// direct link and a shared session page therefore read the same global AFUI
/// configuration and run the same state machine. What happens after the view
/// lapses remains delivery-specific: a direct link returns
/// [`crate::Outcome::Expired`], while a shared page only revokes that browser
/// view and leaves its registered sessions running.
///
/// Pages wait for an answer, withdrawal, or the owning process to end by
/// default. A configured idle budget enables expiry. The global override is
/// `config.json` under
/// [`crate::global_afui_root`] (or the configured directory through the launch file):
///
/// ```json
/// {
///   "attention": {
///     "idle_timeout_s": 900,
///     "grace_period_s": 300
///   }
/// }
/// ```
///
/// `idle_timeout_s: 0` disables attention expiry. `grace_period_s: 0` keeps
/// expiry but removes the warning interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiAttentionPolicy {
    idle_timeout: Option<Duration>,
    grace_period: Duration,
}

impl Default for UiAttentionPolicy {
    fn default() -> Self {
        Self::never()
    }
}

impl UiAttentionPolicy {
    /// Read the global AFUI policy, or return the built-in policy when the file
    /// does not exist.
    pub fn load_global() -> Result<Self> {
        let config = UiSettings::load_global()?;
        Ok(Self::default()
            .with_idle_timeout(Duration::from_secs(config.attention.idle_timeout_s))
            .with_grace_period(Duration::from_secs(config.attention.grace_period_s)))
    }

    /// Nothing lapses. The process or session lifetime is the only bound.
    #[must_use]
    pub fn never() -> Self {
        Self {
            idle_timeout: None,
            grace_period: Duration::ZERO,
        }
    }

    /// Replace the unattended interval. Zero disables attention expiry.
    #[must_use]
    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = (!idle_timeout.is_zero()).then_some(idle_timeout);
        self
    }

    /// Replace the warning interval. Zero lapses without a warning.
    #[must_use]
    pub fn with_grace_period(mut self, grace_period: Duration) -> Self {
        self.grace_period = grace_period;
        self
    }

    #[must_use]
    pub fn idle_timeout(&self) -> Option<Duration> {
        self.idle_timeout
    }

    #[must_use]
    pub fn grace_period(&self) -> Duration {
        self.grace_period
    }
}

/// Where one attention clock stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Live,
    /// Warned, counting down, and still completely usable.
    Expiring {
        remaining: Duration,
    },
    /// Over. A remote credential is revoked and is never silently revived.
    Dead,
}

/// One clock: the last time somebody was here, and how far that has run out.
#[derive(Debug)]
pub(super) struct Attention {
    last_attended: Instant,
    /// Sticky, so returning requires an explicit action rather than the next
    /// background request silently resurrecting a lapsed view.
    dead: bool,
}

impl Attention {
    pub(super) fn new() -> Self {
        Self {
            last_attended: Instant::now(),
            dead: false,
        }
    }

    pub(super) fn attend(&mut self) {
        if !self.dead {
            self.last_attended = Instant::now();
        }
    }

    pub(super) fn phase(&mut self, policy: &UiAttentionPolicy) -> Phase {
        if self.dead {
            return Phase::Dead;
        }
        let Some(idle_timeout) = policy.idle_timeout else {
            return Phase::Live;
        };
        let Some(past_idle) = self.last_attended.elapsed().checked_sub(idle_timeout) else {
            return Phase::Live;
        };
        if past_idle >= policy.grace_period {
            self.dead = true;
            return Phase::Dead;
        }
        Phase::Expiring {
            remaining: policy.grace_period - past_idle,
        }
    }

    fn remaining_until_dead(&mut self, policy: &UiAttentionPolicy) -> Option<Duration> {
        if self.dead {
            return Some(Duration::ZERO);
        }
        let idle_timeout = policy.idle_timeout?;
        let lifetime = idle_timeout.saturating_add(policy.grace_period);
        let remaining = lifetime.saturating_sub(self.last_attended.elapsed());
        if remaining.is_zero() {
            self.dead = true;
        }
        Some(remaining)
    }
}

/// A clock shared by request handlers and remote-view waiters.
///
/// Requests advance the phase lazily. Direct link delivery and established
/// proxy streams also need to end when no further request arrives, so this
/// wrapper adds a wake-up signal and an async deadline to the same clock.
pub(super) struct AttentionClock {
    attention: Mutex<Attention>,
    changed: Notify,
}

impl AttentionClock {
    pub(super) fn new() -> Self {
        Self {
            attention: Mutex::new(Attention::new()),
            changed: Notify::new(),
        }
    }

    /// An unreadable clock is a lapsed one: it must never read as `Live`.
    pub(super) fn phase(&self, policy: &UiAttentionPolicy) -> Phase {
        self.attention
            .lock()
            .map_or(Phase::Dead, |mut attention| attention.phase(policy))
    }

    pub(super) fn attend(&self) {
        if let Ok(mut attention) = self.attention.lock() {
            attention.attend();
            self.changed.notify_waiters();
        }
    }

    /// Shared-page attendance starts a new clock; mount clocks stay terminal.
    pub(super) fn resume(&self) {
        if let Ok(mut attention) = self.attention.lock() {
            *attention = Attention::new();
            self.changed.notify_waiters();
        }
    }

    pub(super) async fn wait_until_resumed(&self, policy: &UiAttentionPolicy) {
        loop {
            let changed = self.changed.notified();
            if self.phase(policy) != Phase::Dead {
                return;
            }
            changed.await;
        }
    }

    pub(super) async fn wait_until_dead(&self, policy: &UiAttentionPolicy) {
        loop {
            // Register before reading the deadline so attention arriving in
            // between cannot be lost and leave this sleeping on an old one.
            let changed = self.changed.notified();
            // An unreadable clock ends the view rather than waiting forever.
            let remaining = match self.attention.lock() {
                Ok(mut attention) => attention.remaining_until_dead(policy),
                Err(_) => Some(Duration::ZERO),
            };
            match remaining {
                None => std::future::pending::<()>().await,
                Some(remaining) if remaining.is_zero() => return,
                Some(remaining) => {
                    tokio::select! {
                        () = tokio::time::sleep(remaining) => {}
                        () = changed => {}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{
        Error,
        settings::{CONFIG_FILE, MAX_CONFIG_BYTES},
    };
    use std::{fs, io::Write};

    use crate::ENV_LOCK;

    #[tokio::test]
    #[allow(clippy::panic)]
    async fn an_unreadable_clock_fails_closed_even_without_an_idle_limit() {
        let clock = AttentionClock::new();
        let poisoned = std::panic::catch_unwind(|| {
            let _guard = clock.attention.lock().unwrap();
            panic!("simulate an interrupted attention update");
        });
        assert!(poisoned.is_err());
        assert_eq!(clock.phase(&UiAttentionPolicy::never()), Phase::Dead);
        tokio::time::timeout(
            Duration::from_secs(1),
            clock.wait_until_dead(&UiAttentionPolicy::never()),
        )
        .await
        .expect("a poisoned clock must end the view");
    }

    #[test]
    fn default_policy_keeps_an_unattended_page_live() {
        let policy = UiAttentionPolicy::default();
        assert_eq!(policy, UiAttentionPolicy::never());
        let mut clock = Attention {
            last_attended: Instant::now() - Duration::from_hours(8),
            dead: false,
        };
        assert_eq!(clock.phase(&policy), Phase::Live);
        assert_eq!(clock.remaining_until_dead(&policy), None);
    }

    #[test]
    fn global_config_replaces_both_intervals_and_zero_disables_expiry() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(CONFIG_FILE);
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(br#"{"attention":{"idle_timeout_s":42,"grace_period_s":7}}"#)
            .unwrap();
        // SAFETY: every AFUI unit test that mutates this variable uses ENV_LOCK.
        let _launch = unsafe { crate::launch::TestLaunchConfig::set(root.path()) };
        let configured = UiAttentionPolicy::load_global().unwrap();
        assert_eq!(configured.idle_timeout(), Some(Duration::from_secs(42)));
        assert_eq!(configured.grace_period(), Duration::from_secs(7));

        fs::write(
            &path,
            br#"{"attention":{"idle_timeout_s":0,"grace_period_s":9}}"#,
        )
        .unwrap();
        let unlimited = UiAttentionPolicy::load_global().unwrap();
        assert_eq!(unlimited.idle_timeout(), None);
        assert_eq!(unlimited.grace_period(), Duration::from_secs(9));
    }

    #[test]
    fn only_an_absent_global_config_uses_defaults() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(CONFIG_FILE);
        // SAFETY: every AFUI unit test that mutates this variable uses ENV_LOCK.
        let _launch = unsafe { crate::launch::TestLaunchConfig::set(root.path()) };
        let missing = UiAttentionPolicy::load_global();
        fs::create_dir(&path).unwrap();
        let directory = UiAttentionPolicy::load_global();
        fs::remove_dir(&path).unwrap();
        fs::write(&path, vec![b' '; MAX_CONFIG_BYTES as usize + 1]).unwrap();
        let oversized = UiAttentionPolicy::load_global();
        fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        let dangling = {
            std::os::unix::fs::symlink(root.path().join("missing.json"), &path).unwrap();
            UiAttentionPolicy::load_global()
        };
        assert_eq!(missing.unwrap().idle_timeout(), None);
        assert!(matches!(directory, Err(Error::Io(_))));
        assert!(oversized.unwrap_err().to_string().contains("1 MiB"));
        #[cfg(unix)]
        assert!(matches!(dangling, Err(Error::Io(_))));
    }

    #[cfg(unix)]
    #[test]
    fn global_config_rejects_a_fifo_without_waiting_for_a_writer() {
        use std::os::unix::ffi::OsStrExt;
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let root = tempfile::tempdir().unwrap();
        let path =
            std::ffi::CString::new(root.path().join(CONFIG_FILE).as_os_str().as_bytes()).unwrap();
        // SAFETY: the C string names a path in this test's private directory.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        // SAFETY: ENV_LOCK serializes configuration access in this test binary.
        let _launch = unsafe { crate::launch::TestLaunchConfig::set(root.path()) };
        let (sender, receiver) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            sender.send(UiAttentionPolicy::load_global()).unwrap();
        });
        let read = receiver.recv_timeout(Duration::from_secs(2));
        assert!(matches!(read.unwrap(), Err(Error::Io(_))));
        reader.join().unwrap();
    }

    #[test]
    fn unknown_attention_config_fields_are_rejected() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(CONFIG_FILE),
            br#"{"attention":{"idle_timeout_s":42,"grace_period_s":7,"typo":1}}"#,
        )
        .unwrap();
        // SAFETY: every AFUI unit test that mutates this variable uses ENV_LOCK.
        let _launch = unsafe { crate::launch::TestLaunchConfig::set(root.path()) };
        let error = UiAttentionPolicy::load_global().unwrap_err();
        assert_eq!(error.kind().as_str(), "config_unreadable");
        let text = error.to_string();
        assert!(text.contains("typo"), "{text}");
        #[cfg(feature = "template")]
        assert!(matches!(error, Error::AttentionConfigInvalid { .. }));
        #[cfg(feature = "template")]
        if let Error::AttentionConfigInvalid {
            source, findings, ..
        } = error
        {
            assert!(
                source.is_none(),
                "source: {source:?}; findings: {findings:?}"
            );
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.pointer.contains("/attention"))
            );
        }
    }
}
