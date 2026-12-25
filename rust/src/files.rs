//! Project files, crash recovery and the recent files list.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use engine::Project;
use serde::{Deserialize, Serialize};

pub const EXTENSION: &str = "oplan";
const FORMAT: &str = "open-project";
/// Raise this when older versions of the app could misread the file.
const VERSION: u32 = 3;

#[derive(Serialize)]
struct FileOut<'a> {
    format: &'a str,
    version: u32,
    project: &'a Project,
}

#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[derive(Deserialize)]
struct Body {
    project: Project,
}

pub fn save(path: &Path, project: &Project) -> Result<(), String> {
    let file = FileOut { format: FORMAT, version: VERSION, project };
    let text = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
    write_whole(path, &text).map_err(|e| format!("Could not save {}: {e}", path.display()))
}

pub fn load(path: &Path) -> Result<Project, String> {
    let name = path.display().to_string();
    let text = fs::read(path).map_err(|e| format!("Could not open {name}: {e}"))?;
    read(&text, &name)
}

/// The two-storey house that comes with the app.
pub fn big_example() -> Result<Project, String> {
    read(include_bytes!("../fixtures/house.oplan"), "The example")
}

fn read(text: &[u8], name: &str) -> Result<Project, String> {
    match serde_json::from_slice::<Header>(text) {
        Ok(h) if h.format == FORMAT && h.version <= VERSION => {}
        Ok(h) if h.format == FORMAT => {
            return Err(format!("{name} was made by a newer version of Open Project."));
        }
        _ => return Err(format!("{name} is not an Open Project file, or it is damaged.")),
    }
    let body: Body =
        serde_json::from_slice(text).map_err(|e| format!("{name} is damaged: {e}"))?;
    Ok(body.project)
}

/// Writes a new file beside the old one, then swaps them. If the power goes at any
/// point, the path holds either the whole old file or the whole new one.
pub fn write_whole(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()); // follow links
    let mut name = path.file_name().ok_or(ErrorKind::InvalidFilename)?.to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    // The swap below would replace a read-only file without complaint on Linux.
    if fs::metadata(&path).is_ok_and(|m| m.permissions().readonly()) {
        return Err(std::io::Error::new(ErrorKind::PermissionDenied, "the file is read-only"));
    }
    let temp = path.with_file_name(name);
    let result = (|| {
        let mut file = File::create(&temp)?;
        file.write_all(data)?;
        if let Ok(old) = fs::metadata(&path) {
            // Some drives do not support permissions; that should not stop a save.
            let _ = file.set_permissions(old.permissions());
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A copy of unsaved work, kept up to date while the app runs.
///
/// Each running app holds a lock on its own `.lock` file. The system releases it even
/// if the app crashes, so a copy whose lock is free was left behind.
pub struct Recovery {
    lock: File,
    lock_path: PathBuf,
    copy_path: PathBuf,
}

#[derive(Serialize)]
struct CopyOut<'a> {
    path: Option<&'a Path>,
    project: &'a Project,
}

#[derive(Deserialize)]
struct CopyIn {
    path: Option<PathBuf>,
    project: Project,
}

/// Unsaved work from an app that did not close properly.
pub struct Lost {
    pub path: Option<PathBuf>,
    pub project: Project,
    pub time: Option<SystemTime>,
    copy_path: PathBuf,
    lock_path: PathBuf,
}

impl Lost {
    pub fn delete(&self) {
        let _ = fs::remove_file(&self.copy_path);
        let _ = fs::remove_file(&self.lock_path);
    }
}

impl Recovery {
    pub fn start(dir: &Path) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        let mut tries = 0;
        loop {
            let nanos = SystemTime::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
            let stem = dir.join(format!("{}-{nanos}", std::process::id()));
            let lock_path = stem.with_extension("lock");
            let result = File::create_new(&lock_path).and_then(|f| f.lock().map(|()| f));
            // Another window opening now can take the new file for a leftover and delete it
            // before it is locked. Then this one starts again.
            match result {
                Ok(lock) if lock_path.exists() => {
                    return Ok(Recovery { lock, lock_path, copy_path: stem.with_extension("json") });
                }
                Err(e) if tries == 100 => return Err(e),
                Ok(_) if tries == 100 => return Err(ErrorKind::ResourceBusy.into()),
                _ => tries += 1,
            }
        }
    }

    pub fn write(&self, path: Option<&Path>, project: &Project) -> std::io::Result<()> {
        write_whole(&self.copy_path, &serde_json::to_vec(&CopyOut { path, project })?)
    }

    /// Call when there is no unsaved work.
    pub fn clear(&self) {
        let _ = fs::remove_file(&self.copy_path);
    }

    /// Call when closing normally with nothing left to save.
    pub fn finish(self) {
        self.clear();
        drop(self.lock);
        let _ = fs::remove_file(self.lock_path);
    }

    /// Newest first. Copies that cannot be read are left on disk.
    pub fn find_lost(dir: &Path) -> Vec<Lost> {
        let mut found = vec![];
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let lock_path = entry.path();
            if lock_path.extension().is_none_or(|e| e != "lock") {
                continue;
            }
            // Held until this file is dealt with, so that its owner cannot lock it halfway.
            let Ok(lock) = File::open(&lock_path) else { continue };
            if lock.try_lock().is_err() {
                continue; // still in use by another window
            }
            let copy_path = lock_path.with_extension("json");
            match fs::read(&copy_path) {
                Ok(data) => {
                    if let Ok(CopyIn { path, project }) = serde_json::from_slice(&data) {
                        let time = fs::metadata(&copy_path).and_then(|m| m.modified()).ok();
                        found.push(Lost { path, project, time, copy_path, lock_path });
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    let _ = fs::remove_file(&lock_path);
                }
                Err(_) => {}
            }
        }
        found.sort_by_key(|l| std::cmp::Reverse(l.time));
        found
    }
}

pub fn load_recent(dir: &Path) -> Vec<PathBuf> {
    let data = fs::read(dir.join("recent.json")).unwrap_or_default();
    serde_json::from_slice(&data).unwrap_or_default()
}

pub fn add_recent(dir: &Path, recent: &mut Vec<PathBuf>, path: &Path) {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    recent.retain(|p| *p != path);
    recent.insert(0, path);
    recent.truncate(8);
    // Losing this list is harmless, so a failure is not worth a message.
    if let Ok(data) = serde_json::to_vec(recent) {
        let _ = fs::create_dir_all(dir).and_then(|()| write_whole(&dir.join("recent.json"), &data));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::example;

    pub struct TempDir(pub PathBuf);
    impl TempDir {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("open-project-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// This file must open in every future version. Never edit it.
    const V1: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/version-1.oplan");

    #[test]
    fn version_1_files_still_open_and_nothing_is_lost() {
        let project = load(Path::new(V1)).unwrap();
        assert_eq!(project.tasks.len(), 8);
        let dir = TempDir::new("v1");
        let copy = dir.0.join("copy.oplan");
        save(&copy, &project).unwrap();
        assert_eq!(load(&copy).unwrap(), project);
        let json = |p: &Path| {
            serde_json::from_slice::<serde_json::Value>(&fs::read(p).unwrap()).unwrap()
        };
        let (mut copy, old) = (json(&copy), json(Path::new(V1)));
        copy["version"] = old["version"].clone();
        assert_eq!(copy, old);
    }

    /// The expected dates came from a separate program that walks the clock a minute at a time.
    #[test]
    fn a_real_house_gets_the_right_dates() {
        let project = big_example().unwrap();
        let schedule = engine::schedule(&project).unwrap();
        let expected: Vec<(engine::Time, engine::Time)> =
            serde_json::from_str(include_str!("../fixtures/house-dates.json")).unwrap();
        assert_eq!(expected.len(), project.tasks.len());
        for (task, dates) in project.tasks.iter().zip(expected) {
            let got = &schedule.tasks[&task.id];
            assert_eq!((got.start, got.finish), dates, "{}", task.name);
        }
        assert_eq!(schedule.warnings, []);
    }

    #[test]
    fn prj01_reopening_gives_the_same_project_and_dates() {
        let dir = TempDir::new("same");
        let path = dir.0.join("Дом №1.oplan");
        let project = example();
        save(&path, &project).unwrap();
        let again = load(&path).unwrap();
        assert_eq!(again, project);
        assert_eq!(engine::schedule(&again), engine::schedule(&project));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "no temporary files left");
    }

    #[test]
    fn wrong_files_are_refused_with_a_reason() {
        let dir = TempDir::new("wrong");
        let path = dir.0.join("x.oplan");
        let check = |text: &str, reason: &str| {
            fs::write(&path, text).unwrap();
            let message = load(&path).unwrap_err();
            assert!(message.contains(reason), "{message}");
        };
        check("", "not an Open Project file");
        check("hello", "not an Open Project file");
        check(r#"{"format":"other","version":1}"#, "not an Open Project file");
        check(r#"{"format":"open-project","version":99,"project":{}}"#, "newer version");
        check(r#"{"format":"open-project","version":1,"project":{}}"#, "damaged");
        let whole = fs::read_to_string(V1).unwrap();
        check(&whole[..whole.len() / 2], "damaged");
        assert!(load(&dir.0.join("missing.oplan")).unwrap_err().contains("Could not open"));
    }

    #[test]
    fn failed_save_keeps_the_old_file() {
        let dir = TempDir::new("failed");
        assert!(save(&dir.0.join("no-such-folder/x.oplan"), &example()).is_err());
        // A folder in the way makes the final swap fail.
        let path = dir.0.join("x.oplan");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "").unwrap();
        assert!(save(&path, &example()).is_err());
        assert!(path.join("keep").exists());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "no temporary files left");
    }

    #[test]
    fn t14_killing_the_app_mid_save_never_damages_the_file() {
        let dir = TempDir::new("kill");
        let path = dir.0.join("x.oplan");
        save(&path, &example()).unwrap();
        for i in 0..15 {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "files::tests::saves_forever", "--ignored"])
                .env("SAVE_TO", &path)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(60 + i * 7));
            child.kill().unwrap();
            child.wait().unwrap();
            load(&path).unwrap();
        }
        assert!(load(&path).unwrap().name.starts_with("Save "), "the child did save");
    }

    #[test]
    #[ignore = "started and killed by the test above"]
    fn saves_forever() {
        let Some(path) = std::env::var_os("SAVE_TO") else { return };
        let mut project = example();
        for i in 0..u32::MAX {
            project.name = format!("Save {i} {}", "x".repeat(200_000));
            save(Path::new(&path), &project).unwrap();
        }
    }

    #[test]
    fn prj02_lost_work_is_found_only_after_a_crash() {
        let dir = TempDir::new("lost");
        let project = example();
        let running = Recovery::start(&dir.0).unwrap();
        running.write(Some(Path::new("/a/b.oplan")), &project).unwrap();
        assert!(Recovery::find_lost(&dir.0).is_empty(), "the other app is still running");

        drop(running); // what a crash does: the lock goes, the files stay
        let lost = Recovery::find_lost(&dir.0);
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].path.as_deref(), Some(Path::new("/a/b.oplan")));
        assert_eq!(lost[0].project, project);
        lost[0].delete();

        let closed = Recovery::start(&dir.0).unwrap();
        closed.write(None, &project).unwrap();
        closed.finish();
        assert!(Recovery::find_lost(&dir.0).is_empty());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn recent_list_has_no_repeats_and_a_limit() {
        let dir = TempDir::new("recent");
        let mut recent = vec![];
        for i in 0..12 {
            add_recent(&dir.0, &mut recent, &dir.0.join(format!("{i}")));
        }
        add_recent(&dir.0, &mut recent, &dir.0.join("10"));
        assert_eq!(recent.len(), 8);
        assert_eq!(recent[0], dir.0.join("10"));
        assert_eq!(recent[1], dir.0.join("11"));
        assert_eq!(load_recent(&dir.0), recent);
    }

    #[test]
    fn read_only_files_are_not_replaced() {
        let dir = TempDir::new("read-only");
        let path = dir.0.join("x.oplan");
        save(&path, &example()).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();
        let mut other = example();
        other.name = "Other".into();
        let error = save(&path, &other);
        #[allow(clippy::permissions_set_readonly_false)] // so that Windows can delete it
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        assert!(error.unwrap_err().contains("read-only"));
        assert_eq!(load(&path).unwrap(), example());
    }

    #[test]
    fn windows_opened_at_the_same_moment_all_get_recovery() {
        let dir = TempDir::new("race");
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..150 {
                        Recovery::find_lost(&dir.0);
                        let r = Recovery::start(&dir.0).unwrap();
                        assert!(r.lock_path.exists(), "another window deleted the lock");
                        r.finish();
                    }
                });
            }
        });
    }

    /// Damaged files must give a message or open, never crash.
    #[test]
    fn damaged_files_never_crash_the_engine() {
        let whole = fs::read(V1).unwrap();
        let dir = TempDir::new("damaged");
        let path = dir.0.join("x.oplan");
        let mut random = crate::text::tests::Random(7);
        let mut opened = 0;
        for _ in 0..3000 {
            let mut data = whole.clone();
            for _ in 0..=random.below(3) {
                let at = random.below(data.len());
                // Digits hit numbers and dates, which is where the trouble would be.
                let digit = b"0123456789-"[random.below(11)];
                if data[at].is_ascii_digit() || random.below(4) == 0 {
                    data[at] = digit;
                } else if let Some(d) = data[at..].iter().position(u8::is_ascii_digit) {
                    data.splice(at + d..at + d, [digit; 3]);
                }
            }
            fs::write(&path, &data).unwrap();
            if let Ok(project) = load(&path) {
                opened += 1;
                let _ = engine::schedule(&project).map_err(|e| crate::text::explain(&e, &project));
                crate::text::show_links(&project);
            }
        }
        assert!(opened > 500, "only {opened} got past the file check");
    }
}
