//! Image paths of running processes, remembered between scans (Windows). Asking for one
//! means opening the process, and nearly all of them were there two seconds ago.

use std::collections::HashMap;

/// Every this many scans all paths are asked again, in case a process id was reused by a
/// process that looks the same in the snapshot.
const ASK_AGAIN_EVERY: u32 = 15;

#[derive(Default)]
pub(super) struct ImagePaths {
    scans: u32,
    previous: HashMap<u32, Known>,
    current: HashMap<u32, Known>,
}

struct Known {
    parent: u32,
    exe: String,
    path: String,
}

impl ImagePaths {
    /// Call before each scan. Processes the last scan did not see are forgotten.
    pub(super) fn start_scan(&mut self) {
        self.previous = std::mem::take(&mut self.current);
        self.scans += 1;
        if self.scans >= ASK_AGAIN_EVERY {
            self.scans = 0;
            self.previous.clear();
        }
    }

    /// The process's image path, from `ask` unless this same process is known. A failure
    /// is not remembered.
    pub(super) fn path(
        &mut self,
        pid: u32,
        parent: u32,
        exe: &str,
        ask: impl FnOnce(u32) -> Option<String>,
    ) -> Option<String> {
        let known = match self.previous.remove(&pid) {
            Some(known) if known.parent == parent && known.exe == exe => known,
            _ => Known {
                parent,
                exe: exe.to_owned(),
                path: ask(pid)?,
            },
        };
        let path = known.path.clone();
        self.current.insert(pid, known);
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_process_is_asked_again_only_now_and_then() {
        let mut paths = ImagePaths::default();
        let mut asked = 0;
        for _ in 0..ASK_AGAIN_EVERY * 2 {
            paths.start_scan();
            let path = paths.path(8, 4, "a.exe", |_| {
                asked += 1;
                Some("C:\\a.exe".into())
            });
            assert_eq!(path.as_deref(), Some("C:\\a.exe"));
        }
        assert_eq!(asked, 3);
    }

    #[test]
    fn a_reused_id_a_gap_and_a_failure_are_asked_again() {
        let mut paths = ImagePaths::default();
        paths.start_scan();
        assert_eq!(paths.path(8, 4, "a.exe", |_| None), None);
        paths.start_scan();
        assert!(paths.path(8, 4, "a.exe", |_| Some("old".into())).is_some());
        paths.start_scan();
        assert_eq!(
            paths.path(8, 4, "b.exe", |_| Some("new".into())).as_deref(),
            Some("new")
        );
        // Not seen by this scan, so forgotten by the next.
        paths.start_scan();
        paths.start_scan();
        assert_eq!(
            paths
                .path(8, 4, "b.exe", |_| Some("newer".into()))
                .as_deref(),
            Some("newer")
        );
    }
}
