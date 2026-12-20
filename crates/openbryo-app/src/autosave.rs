//! Own the live session's save paths. Accessing either path for a synchronous
//! operation first joins the previous autosave, including its backup and syncs.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use openbryo_world::save::{SaveData, SaveManager, SaveSlotId};

type Outcome = Result<(), String>;

pub(crate) struct SessionSaves {
    directory: PathBuf,
    quick_path: PathBuf,
    pending: Option<JoinHandle<Outcome>>,
    notices: VecDeque<Outcome>,
    first_failure: Option<String>,
}

fn commit(directory: &Path, snapshot: &SaveData) -> Outcome {
    SaveManager::save_to_slot(directory, SaveSlotId::Autosave, snapshot).map(|_| ())
}

impl SessionSaves {
    pub(crate) fn new(directory: PathBuf, quick_path: PathBuf) -> Self {
        Self {
            directory,
            quick_path,
            pending: None,
            notices: VecDeque::new(),
            first_failure: None,
        }
    }

    pub(crate) fn synced_dir(&mut self) -> &Path {
        self.flush();
        &self.directory
    }

    pub(crate) fn synced_quick_path(&mut self) -> &Path {
        self.flush();
        &self.quick_path
    }

    /// The simulation thread has already frozen all live state in this snapshot.
    pub(crate) fn autosave(&mut self, snapshot: SaveData) {
        self.start(snapshot, |directory, snapshot| {
            thread::Builder::new()
                .name("autosave".into())
                .spawn(move || commit(&directory, &snapshot))
        });
    }

    fn start(
        &mut self,
        snapshot: SaveData,
        spawn: impl FnOnce(PathBuf, Arc<SaveData>) -> io::Result<JoinHandle<Outcome>>,
    ) {
        // Backpressure on a second request preserves every generation in order.
        self.flush();
        let snapshot = Arc::new(snapshot);
        match spawn(self.directory.clone(), Arc::clone(&snapshot)) {
            Ok(worker) => self.pending = Some(worker),
            Err(error) => {
                // Only a failed spawn guarantees that the write never started.
                eprintln!("Cannot start autosave worker ({error}), saving synchronously");
                self.complete(commit(&self.directory, &snapshot));
            }
        }
    }

    fn complete(&mut self, result: Outcome) {
        if let Err(error) = &result {
            eprintln!("Autosave failed: {error}");
            self.first_failure
                .get_or_insert_with(|| format!("Autosave failed: {error}"));
        }
        self.notices.push_back(result);
    }

    /// Polling never waits for disk I/O. A fenced operation may already have
    /// joined a worker, so deliver its result through the same notification path.
    pub(crate) fn poll(&mut self) -> Option<Outcome> {
        if self.pending.as_ref().is_some_and(JoinHandle::is_finished) {
            self.flush();
        }
        self.notices.pop_front()
    }

    pub(crate) fn flush(&mut self) {
        if let Some(worker) = self.pending.take() {
            self.complete(
                worker
                    .join()
                    .unwrap_or_else(|_| Err("autosave worker panicked".into())),
            );
        }
    }

    /// Even an earlier, already displayed error must prevent a successful run
    /// report. Call explicitly before producing a report or exiting the process.
    pub(crate) fn finish(&mut self) -> Option<&str> {
        self.flush();
        self.first_failure.as_deref()
    }
}

impl Drop for SessionSaves {
    fn drop(&mut self) {
        // Also cover a future early return or unwind from the simulation loop.
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_world::rpg::RpgState;
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    struct Profile(PathBuf);

    impl Profile {
        fn new(label: &str) -> Self {
            let directory =
                std::env::temp_dir().join(format!("openbryo-async-{}-{label}", std::process::id()));
            fs::create_dir(&directory).unwrap();
            Self(directory)
        }

        fn saves(&self) -> SessionSaves {
            // An explicit quicksave copy may alias the active autosave.
            SessionSaves::new(self.0.clone(), self.0.join("autosave.json"))
        }

        fn generation(&self, backup: bool) -> u64 {
            let name = if backup {
                "autosave.json.bak"
            } else {
                "autosave.json"
            };
            SaveData::read_from_file(self.0.join(name))
                .unwrap()
                .play_time_secs
        }
    }

    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot(generation: u64) -> SaveData {
        SaveData::from_runtime(
            "Kitchen",
            "Test",
            [generation as f32, 2.0, 3.0],
            10.0,
            5.0,
            true,
            12.0,
            &RpgState::default(),
        )
        .with_metadata(
            "AUTOSAVE",
            "Kitchen",
            "Explore",
            generation,
            1_700_000_000 + generation,
        )
        .with_loaded_plugins(&["Game.esm".into()])
    }

    #[test]
    fn no_early_success_and_back_to_back_autosaves_rotate_in_request_order() {
        let profile = Profile::new("order");
        let mut saves = profile.saves();
        let (ready, started) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        saves.start(snapshot(1), |dir, data| {
            thread::Builder::new().spawn(move || {
                ready.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                commit(&dir, &data)
            })
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(saves.poll(), None);
        assert!(!profile.0.join("autosave.json").exists());
        release.send(()).unwrap();
        saves.autosave(snapshot(2));
        saves.autosave(snapshot(3));
        let latest = SaveManager::latest_slot(saves.synced_dir()).unwrap();
        assert_eq!(latest.play_time_secs, 3);
        assert_eq!(profile.generation(false), 3);
        assert_eq!(profile.generation(true), 2);
        for _ in 0..3 {
            assert_eq!(saves.poll(), Some(Ok(())));
        }
        assert_eq!(saves.poll(), None);
    }

    #[test]
    fn reads_copies_and_deletes_wait_for_commits() {
        let profile = Profile::new("access");
        let mut saves = profile.saves();
        saves.autosave(snapshot(1));
        let loaded = SaveData::read_from_file(saves.synced_quick_path()).unwrap();
        assert_eq!(loaded.loaded_plugins, ["Game.esm"]);
        assert_eq!(loaded.pos, [1.0, 2.0, 3.0]);
        saves.autosave(snapshot(2));
        SaveManager::quicksave(
            saves.synced_dir(),
            Some(&profile.0.join("autosave.json")),
            &snapshot(3),
        )
        .unwrap();
        assert_eq!(profile.generation(false), 3);
        assert_eq!(profile.generation(true), 2);
        saves.autosave(snapshot(4));
        assert_eq!(
            SaveManager::load_from_slot(saves.synced_dir(), SaveSlotId::Autosave)
                .unwrap()
                .play_time_secs,
            4
        );
        saves.autosave(snapshot(5));
        SaveManager::delete_slot(saves.synced_dir(), SaveSlotId::Autosave).unwrap();
        assert_eq!(saves.finish(), None);
        assert!(!profile.0.join("autosave.json").exists());
        assert!(!profile.0.join("autosave.json.bak").exists());
    }

    #[test]
    fn failed_start_falls_back_and_failed_writes_leave_valid_generations_intact() {
        let profile = Profile::new("failure");
        let mut saves = profile.saves();
        saves.start(snapshot(1), |_, _| {
            Err(io::Error::other("no thread available"))
        });
        assert_eq!(saves.poll(), Some(Ok(())));
        assert_eq!(profile.generation(false), 1);
        saves.autosave(snapshot(2));
        let mut invalid = snapshot(3);
        invalid.pos[0] = f32::NAN;
        saves.autosave(invalid);
        saves.flush();
        assert_eq!(saves.poll(), Some(Ok(())));
        assert!(matches!(saves.poll(), Some(Err(_))));
        assert!(saves.finish().is_some());
        assert_eq!(profile.generation(false), 2);
        assert_eq!(profile.generation(true), 1);
        saves.autosave(snapshot(4));
        assert!(saves.finish().is_some());
        assert_eq!(profile.generation(false), 4);
        assert_eq!(profile.generation(true), 2);
    }

    #[test]
    fn worker_panic_is_reported_without_retrying_an_ambiguous_commit() {
        let profile = Profile::new("panic");
        let mut saves = profile.saves();
        saves.autosave(snapshot(1));
        saves.start(snapshot(2), |dir, data| {
            thread::Builder::new().spawn(move || {
                commit(&dir, &data).unwrap();
                panic!("worker stopped after changing the file");
            })
        });
        assert!(saves.finish().unwrap().contains("panicked"));
        assert_eq!(profile.generation(false), 2);
        assert_eq!(profile.generation(true), 1);
    }

    #[test]
    fn disk_error_prevents_a_successful_exit_report() {
        let profile = Profile::new("io");
        let mut saves = profile.saves();
        let path = profile.0.join("autosave.json");
        fs::create_dir(&path).unwrap();
        saves.autosave(snapshot(1));
        assert!(saves.finish().unwrap().contains("Autosave failed"));
        assert!(matches!(saves.poll(), Some(Err(_))));
        assert!(path.is_dir());
        assert!(saves.finish().is_some());
    }

    #[test]
    fn explicit_exit_waits_even_when_destructors_do_not_run() {
        const CHILD: &str = "OPENBRYO_TEST_AUTOSAVE_EXIT";
        if let Some(dir) = std::env::var_os(CHILD) {
            let dir = PathBuf::from(dir);
            assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
            let mut saves = SessionSaves::new(dir, PathBuf::new());
            saves.autosave(snapshot(1));
            saves.autosave(snapshot(2));
            std::process::exit(i32::from(saves.finish().is_some()));
        }
        let profile = Profile::new("process-exit");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "autosave::tests::explicit_exit_waits_even_when_destructors_do_not_run",
            ])
            .env(CHILD, &profile.0)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(profile.generation(false), 2);
        assert_eq!(profile.generation(true), 1);
    }

    #[test]
    fn exit_and_early_return_join_the_final_commit() {
        let profile = Profile::new("exit");
        let mut saves = profile.saves();
        saves.autosave(snapshot(1));
        assert_eq!(saves.finish(), None);
        assert_eq!(profile.generation(false), 1);
        let leave_early = || -> Result<(), &'static str> {
            let mut session = profile.saves();
            session.autosave(snapshot(2));
            Err("interrupted")
        };
        assert!(leave_early().is_err());
        assert_eq!(profile.generation(false), 2);
        assert_eq!(profile.generation(true), 1);
    }
}
