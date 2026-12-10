//! File Provider's late-eviction policy for sync reads.
//!
//! A file may become dataless after both its pathname and opened descriptor were checked. macOS
//! normally materialises it synchronously when read, which downloads data the user did not ask for
//! and can block the sync thread. `setiopolicy_np` makes that final read fail with `EDEADLK` instead.

use crate::platform::DatalessFilePolicy;
use std::io::{self, Read};

const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: libc::c_int = 3;
const IOPOL_SCOPE_THREAD: libc::c_int = 1;
const IOPOL_MATERIALIZE_DATALESS_FILES_OFF: libc::c_int = 1;

unsafe extern "C" {
    fn getiopolicy_np(iotype: libc::c_int, scope: libc::c_int) -> libc::c_int;
    fn setiopolicy_np(iotype: libc::c_int, scope: libc::c_int, policy: libc::c_int) -> libc::c_int;
}

struct MaterialisationScope {
    previous: libc::c_int,
    active: bool,
}

impl MaterialisationScope {
    fn enter() -> io::Result<Self> {
        // SAFETY: the integer constants are declared by macOS's <sys/resource.h>; this reads and
        // changes only the calling thread's VFS materialisation policy.
        let previous = unsafe { getiopolicy_np(IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES, IOPOL_SCOPE_THREAD) };
        if previous < 0 {
            return Err(io::Error::last_os_error());
        }
        let result = unsafe {
            setiopolicy_np(
                IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                IOPOL_SCOPE_THREAD,
                IOPOL_MATERIALIZE_DATALESS_FILES_OFF,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { previous, active: true })
    }

    fn restore(mut self) -> io::Result<()> {
        let result = unsafe {
            setiopolicy_np(
                IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                IOPOL_SCOPE_THREAD,
                self.previous,
            )
        };
        if result == 0 {
            self.active = false;
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

impl Drop for MaterialisationScope {
    fn drop(&mut self) {
        if self.active {
            // A panic or an earlier read error still restores the thread. There is no caller to
            // report a Drop error to; the ordinary path uses `restore` and returns one.
            let _ = unsafe {
                setiopolicy_np(
                    IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                    IOPOL_SCOPE_THREAD,
                    self.previous,
                )
            };
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct MacDatalessFilePolicy;

impl DatalessFilePolicy for MacDatalessFilePolicy {
    fn read_to_end(&self, reader: &mut dyn Read, bytes: &mut Vec<u8>) -> io::Result<usize> {
        let scope = MaterialisationScope::enter()?;
        let read = reader.read_to_end(bytes);
        let restored = scope.restore();
        match (read, restored) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Ok(read), Ok(())) => Ok(read),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::macos::fs::MetadataExt;
    use std::path::PathBuf;

    const SF_DATALESS: u32 = 0x4000_0000;

    #[test]
    fn an_ordinary_read_restores_the_threads_previous_policy() {
        let mut file = tempfile::tempfile().expect("temporary file");
        std::io::Write::write_all(&mut file, b"bytes").expect("write fixture");
        std::io::Seek::rewind(&mut file).expect("rewind fixture");
        let before = unsafe { getiopolicy_np(IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES, IOPOL_SCOPE_THREAD) };
        assert!(before >= 0, "could not read the initial policy: {}", io::Error::last_os_error());

        MacDatalessFilePolicy.read_to_end(&mut file, &mut Vec::new()).expect("ordinary read");

        let after = unsafe { getiopolicy_np(IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES, IOPOL_SCOPE_THREAD) };
        assert_eq!(after, before, "the sync read changed the next operation on this thread");
    }

    #[test]
    #[ignore = "owner: requires a real iCloud or File Provider file prepared with Remove Download"]
    fn a_real_file_provider_placeholder_is_not_materialized_by_the_sync_read_policy() {
        let path = PathBuf::from(
            std::env::var_os("DIBS_TEST_DATALESS_FILE")
                .expect("set DIBS_TEST_DATALESS_FILE to a real evicted File Provider file"),
        );
        let before = std::fs::symlink_metadata(&path).expect("placeholder metadata");
        assert_ne!(before.st_flags() & SF_DATALESS, 0, "the fixture is already downloaded");
        let mut file = std::fs::File::open(&path).expect("open placeholder without reading it");
        let mut bytes = Vec::new();

        let error = MacDatalessFilePolicy
            .read_to_end(&mut file, &mut bytes)
            .expect_err("the policy allowed a dataless file to materialize");

        assert_eq!(error.raw_os_error(), Some(libc::EDEADLK));
        assert!(bytes.is_empty(), "a refused read returned bytes");
        let after = std::fs::symlink_metadata(&path).expect("placeholder after refused read");
        assert_ne!(after.st_flags() & SF_DATALESS, 0, "the refused read downloaded the fixture");
    }
}
