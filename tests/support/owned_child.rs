//! A child process a test owns for exactly as long as the test runs.
//!
//! `std::process::Child` neither kills nor reaps on drop, so a test that
//! panics between spawn and its own shutdown leaves the process running with
//! no parent. A browser left that way keeps its profile, its sockets and any
//! wake lock a page took. `OwnedChild` stops and reaps the process whenever its
//! owner goes away: a normal return, an early return or an unwinding assertion.

use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command, Output};

pub struct OwnedChild(Option<Child>);

pub trait SpawnOwned {
    fn spawn_owned(&mut self) -> io::Result<OwnedChild>;
}

impl SpawnOwned for Command {
    fn spawn_owned(&mut self) -> io::Result<OwnedChild> {
        self.spawn().map(|child| OwnedChild(Some(child)))
    }
}

impl OwnedChild {
    /// Hand the process to `Child::wait_with_output`, which owns it until it exits.
    #[allow(dead_code)]
    pub fn wait_with_output(mut self) -> io::Result<Output> {
        self.0
            .take()
            .expect("an owned child is present until it is consumed")
            .wait_with_output()
    }
}

impl Deref for OwnedChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        self.0
            .as_ref()
            .expect("an owned child is present until it is consumed")
    }
}

impl DerefMut for OwnedChild {
    fn deref_mut(&mut self) -> &mut Child {
        self.0
            .as_mut()
            .expect("an owned child is present until it is consumed")
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        let Some(child) = self.0.as_mut() else {
            return;
        };
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}
