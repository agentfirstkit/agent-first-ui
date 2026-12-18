//! What this listener is currently proxying, and for how much longer.
//!
//! One session's whole life on this page is here: the credential it is reached
//! at, the clock that decides whether anybody is still watching, and the three
//! endings — the session stopping, the view lapsing, a person asking for it
//! back. Kept together because they are one decision made in four places
//! otherwise, and the interesting parts are the transitions rather than the
//! table.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::addressing::frame_address;
use super::attention::{Phase, UiAttentionPolicy};
use super::proxy::{Proxied, Upstream};
use crate::{Result, UiAccessToken, UiExpiry, UiSessionEntry};

/// One session as this listener currently serves it.
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(super) struct MountedSession {
    pub(super) entry: UiSessionEntry,
    pub(super) phase: Phase,
    /// Lapsing removes the address so the page can drop its frame.
    pub(super) address: Option<MountedAddress>,
}

/// How a host reaches a mounted session. Both strings carry a credential.
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(super) struct MountedAddress {
    /// The credential alone, for a host that spells the address from its own base.
    pub(super) mount_secret: String,
    /// The frame address carries the only credential the Provider UI receives.
    /// The session's own access URL stays inside this process.
    pub(super) proxy_url_secret: String,
    /// The session's own port, when each session is given one.
    pub(super) mount_port: Option<u16>,
}

/// The proxied sessions, indexed by the two things that look them up.
#[derive(Default)]
pub(super) struct Mounts {
    instances: HashMap<String, String>,
    by_secret: HashMap<String, Mount>,
    by_session: HashMap<String, String>,
    /// Sessions whose remote view has lapsed. They are still running and still
    /// listed — this is the page's memory that it is not to mount them again
    /// until somebody asks, which is what stops the next publish from undoing
    /// the thing that just expired.
    lapsed: HashSet<String>,
}

/// One session, reachable through this listener.
struct Mount {
    token: UiAccessToken,
    proxied: Arc<Proxied>,
}

impl Mount {
    fn revoke(&self) {
        self.token.revoke();
        self.proxied.revoke();
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl Mounts {
    /// Bring the table in line with what is actually running.
    ///
    /// This is the whole lifecycle: a session that has appeared gets a
    /// credential, a session that has ended has its credential revoked and its
    /// path removed, and a session nobody has attended to long enough loses its
    /// credential without losing itself. Nothing is asked of the Provider, and
    /// nothing here survives the session it belongs to.
    ///
    /// Reading this list is deliberately **not** attending to anything. The
    /// serve loop republishes it several times a second whether or not a person
    /// is in front of any host, so a read that renewed what it reported would be
    /// a clock that never ran down. Attention arrives through [`Self::attend`]
    /// and through traffic to a frame, and through nothing else.
    pub(super) fn reconcile(
        &mut self,
        resolve: &dyn crate::ResolveSession,
        entries: &[UiSessionEntry],
        attention_policy: &UiAttentionPolicy,
        shell_authority: Option<&str>,
        unattended: bool,
    ) -> Result<Vec<MountedSession>> {
        for entry in entries {
            if self
                .instances
                .insert(entry.session_id.clone(), entry.registration_id.clone())
                .as_ref()
                != Some(&entry.registration_id)
            {
                self.lapsed.remove(&entry.session_id);
            }
        }
        if unattended {
            self.lapse_all();
            self.lapsed
                .extend(entries.iter().map(|entry| entry.session_id.clone()));
        }
        let Mounts {
            instances,
            by_secret,
            by_session,
            lapsed,
        } = self;
        let live: HashSet<&str> = entries
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect();
        instances.retain(|id, _| live.contains(id.as_str()));
        by_session.retain(|session_id, secret| {
            if live.contains(session_id.as_str()) {
                return true;
            }
            if let Some(mount) = by_secret.remove(secret) {
                mount.revoke();
            }
            false
        });
        // A session that ended is forgotten entirely, lapse included: if it
        // comes back it is a new session with a new id, and holding a grudge
        // against an id nothing is using is just a leak.
        lapsed.retain(|session_id| live.contains(session_id.as_str()));

        let mut sessions = Vec::with_capacity(entries.len());
        for entry in entries {
            if let Some(secret) = by_session.get(&entry.session_id)
                && let Some(mount) = by_secret.get(secret)
                && (mount.proxied.registration_id != entry.registration_id
                    || mount.proxied.endpoint != entry.endpoint)
            {
                by_secret.remove(secret);
                by_session.remove(&entry.session_id);
            }
            let Some(upstream) = entry
                .endpoint
                .logical_url_secret()
                .ok()
                .as_deref()
                .and_then(Upstream::parse)
            else {
                continue;
            };
            let mut phase = Phase::Live;
            if lapsed.contains(&entry.session_id) {
                phase = Phase::Dead;
            } else {
                let usable = by_session
                    .get(&entry.session_id)
                    .and_then(|secret| by_secret.get_mut(secret))
                    .filter(|mount| mount.proxied.upstream == upstream)
                    .map(|mount| {
                        if mount.token.is_revoked() {
                            Phase::Dead
                        } else {
                            mount.proxied.attention.phase(attention_policy)
                        }
                    });
                match usable {
                    Some(Phase::Dead) | None => {
                        if let Some(stale) = by_session.remove(&entry.session_id)
                            && let Some(mount) = by_secret.remove(&stale)
                        {
                            // Revoked, not merely dropped: a frame address that
                            // leaked is this credential, and its whole promise
                            // is that it stops working here.
                            mount.revoke();
                        }
                        if usable == Some(Phase::Dead) {
                            lapsed.insert(entry.session_id.clone());
                            phase = Phase::Dead;
                        } else {
                            let Ok(dialer) = resolve.resolve(entry) else {
                                continue;
                            };
                            let token = UiAccessToken::issue(UiExpiry::Never)?;
                            let secret = token.secret().expose_secret().to_owned();
                            by_secret.insert(
                                secret.clone(),
                                Mount {
                                    token,
                                    proxied: Arc::new(Proxied::new(upstream, entry, dialer)),
                                },
                            );
                            by_session.insert(entry.session_id.clone(), secret);
                        }
                    }
                    Some(known) => phase = known,
                }
            }

            let address = if phase == Phase::Dead {
                None
            } else {
                let Some(secret) = by_session.get(&entry.session_id) else {
                    continue;
                };
                let Some(framed_at) = frame_address(secret, shell_authority) else {
                    continue;
                };
                Some(MountedAddress {
                    mount_secret: secret.clone(),
                    proxy_url_secret: framed_at,
                    mount_port: None,
                })
            };
            sessions.push(MountedSession {
                entry: entry.clone(),
                phase,
                address,
            });
        }
        Ok(sessions)
    }

    /// Revoke every mount, including streams holding a clone of the proxy.
    pub(super) fn lapse_all(&mut self) {
        self.lapsed.extend(self.by_session.keys().cloned());
        self.by_session.clear();
        self.by_secret.clear();
    }

    /// Somebody is looking at these. A session already lapsed is skipped rather
    /// than revived — coming back is [`Self::revive`], an act a person performs
    /// on one card, not something a heartbeat does to everything it can reach.
    pub(super) fn attend(&mut self, session_ids: &[String], policy: &UiAttentionPolicy) {
        for session_id in session_ids {
            let Some(secret) = self.by_session.get(session_id).cloned() else {
                continue;
            };
            if let Some(mount) = self.by_secret.get_mut(&secret) {
                if mount.proxied.attention.phase(policy) == Phase::Dead {
                    mount.revoke();
                } else {
                    mount.proxied.attention.attend();
                }
            }
        }
    }

    /// Stop refusing to mount this session. Mounting it again is
    /// [`Self::reconcile`]'s job on the next publish — this only takes the refusal
    /// away, and the credential that lapsed stays revoked.
    pub(super) fn revive(&mut self, session_id: &str) -> bool {
        self.lapsed.remove(session_id)
    }

    /// The live mount belonging to a session already published to a host.
    pub(super) fn lookup_session(
        &self,
        session_id: &str,
        attention_policy: &UiAttentionPolicy,
    ) -> Option<Arc<Proxied>> {
        self.lookup(self.by_session.get(session_id)?, attention_policy)
    }

    pub(super) fn lookup(&self, secret: &str, policy: &UiAttentionPolicy) -> Option<Arc<Proxied>> {
        let mount = self.by_secret.get(secret)?;
        (!mount.token.is_revoked() && mount.proxied.attention.phase(policy) != Phase::Dead)
            .then(|| mount.proxied.clone())
    }

    /// The session a proxy credential names, if it is still live.
    ///
    /// The lookup is a hash of the candidate; the check that decides is
    /// constant-time and honours revocation. A credential that fails it never
    /// reaches this session's cookie jar, which is what keeps one session's
    /// cookies out of another's requests.
    pub(super) fn authorize(
        &mut self,
        secret: &str,
        attention_policy: &UiAttentionPolicy,
    ) -> Option<Arc<Proxied>> {
        let mount = self.by_secret.get_mut(secret)?;
        if !mount.token.authorize(secret) {
            return None;
        }
        // Still served while the warning runs: five minutes of a broken frame
        // is not a warning, it is the outage arriving early.
        if mount.proxied.attention.phase(attention_policy) == Phase::Dead {
            mount.revoke();
            return None;
        }
        mount.proxied.attention.attend();
        Some(Arc::clone(&mount.proxied))
    }
}
