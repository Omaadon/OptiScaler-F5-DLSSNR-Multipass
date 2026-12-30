//! Updating an installed game: what changes, what never does, and that Remove still gives the first folder back.
use f5setup_core::change::{self, Preview, Target};
use f5setup_core::mapping::PACK_SOURCE;
use f5setup_core::package::{StagedFile, StagedPack};
use f5setup_core::plan::Choice;
use f5setup_core::settings::{self, faults};
use f5setup_core::snapshot::snapshot;
use f5setup_core::*;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

type Files = [(&'static str, &'static str)];

const INI: &str = "[Menu]\r\nShortcutKey=auto\r\nCompactTheme=auto\r\n";
const V1: &Files = &[
    ("OptiScaler.dll", "dll v1"),
    ("OptiScaler.ini", INI),
    ("OptiScaler/a.dll", "a v1"),
    ("OptiScaler/same.dll", "same"),
    ("OptiScaler/old.dll", "old v1"),
    ("OptiScaler/gone/x.txt", "x v1"),
    ("OptiScaler/nr_kernels/S/set.txt", "set v1"),
    ("OptiScaler/nr_kernels/S/nr_engine.dll", "engine v1"),
];
const V2: &Files = &[
    ("OptiScaler.dll", "dll v2"),
    ("OptiScaler.ini", "[Menu]\r\nShortcutKey=auto\r\nCompactTheme=auto\r\nNewKey=1\r\n"),
    ("OptiScaler/a.dll", "a v2"),
    ("OptiScaler/same.dll", "same"),
    ("OptiScaler/newdir/n.txt", "n v2"),
    ("OptiScaler/nr_kernels/S/set.txt", "set v2"),
    ("OptiScaler/nr_kernels/S/nr_engine.dll", "engine v2"),
];
const V3: &Files = &[
    ("OptiScaler.dll", "dll v3"),
    ("OptiScaler.ini", INI),
    ("OptiScaler/a.dll", "a v3"),
    ("OptiScaler/old.dll", "old v3"),
];

struct Fx {
    tmp: tempfile::TempDir,
    game: PathBuf,
    app: AppDirs,
    manifest: PathBuf,
    /// The folder before the first install.
    first: BTreeMap<String, String>,
    stages: usize,
}

impl Fx {
    fn stage(&mut self, files: &Files) -> StagedPackage {
        self.stages += 1;
        let zip = self.tmp.path().join(format!("r{}.zip", self.stages));
        let mut z = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for (n, d) in files {
            z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(d.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        Package::open(&zip).unwrap().stage(&self.tmp.path().join(format!("s{}", self.stages)), |_| true).unwrap()
    }
    fn write(&self, rel: &str, data: &str) {
        let p = self.game.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.game.join(rel)).unwrap()
    }
    fn there(&self, rel: &str) -> bool {
        self.game.join(rel).exists()
    }
    fn record(&self) -> Manifest {
        Manifest::load(&self.manifest).unwrap()
    }
    /// The folder, without the record.
    fn shot(&self) -> BTreeMap<String, String> {
        let mut s = snapshot(&self.game).unwrap();
        s.remove(MANIFEST_NAME);
        s
    }
    fn preview(&self, st: &StagedPackage, name: &str, choices: &[(&str, Choice)]) -> Preview {
        change::preview(&self.manifest, st, &target(name), &chosen(choices)).unwrap()
    }
    fn run(&self, st: &StagedPackage, name: &str, choices: &[(&str, Choice)]) -> Result<Option<String>> {
        let c = chosen(choices);
        let p = change::preview(&self.manifest, st, &target(name), &c)?;
        change::apply(&self.manifest, &self.app, st, &target(name), &c, &p.token, &Logger::null(), &mut |_| {})
    }
    fn update(&mut self, files: &Files, name: &str) -> Preview {
        let st = self.stage(files);
        let p = self.preview(&st, name, &[]);
        assert_eq!(self.run(&st, name, &[]).unwrap(), None);
        let m = self.record();
        assert!(!m.unfinished() && m.version == 1);
        p
    }
    fn remove(&self) {
        remove(&self.manifest, &self.app, &Logger::null(), &HashMap::new()).unwrap();
    }
}

fn target(name: &str) -> Target<'_> {
    Target { release: name, sha256: None }
}
fn chosen(c: &[(&str, Choice)]) -> HashMap<String, Choice> {
    c.iter().map(|(p, c)| (p.to_string(), *c)).collect()
}

/// V1 installed into a folder that had `before`.
fn installed(before: &[(&str, &str)], choices: &[(&str, Choice)]) -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    let app = AppDirs::new(tmp.path().join("app"));
    let manifest = game.join(MANIFEST_NAME);
    let mut fx = Fx { tmp, game, app, manifest, first: BTreeMap::new(), stages: 0 };
    fx.write("Game.exe", "exe");
    for (n, d) in before {
        fx.write(n, d);
    }
    fx.first = snapshot(&fx.game).unwrap();
    let st = fx.stage(V1);
    let plan = Plan::build_with(&fx.game.join("Game.exe"), &st, "dxgi.dll", &[], "v0.1.42-Optiscaler-F5.zip", &chosen(choices)).unwrap();
    apply(&plan, &st, &fx.app, &Logger::null()).unwrap();
    fx
}

const BEFORE: &[(&str, &str)] = &[("dxgi.dll", "the game's dxgi"), ("OptiScaler/old.dll", "the game's old.dll")];

#[test]
fn an_update_swaps_our_files_and_remove_still_gives_the_first_folder() {
    let mut fx = installed(BEFORE, &[]);
    fx.write("OptiScaler.ini", "[Menu]\r\nShortcutKey=0x24\r\n");
    fx.write("OptiScaler/OptiScaler.log", "a log");
    let p = fx.update(V2, "v0.1.43-Optiscaler-F5.zip");
    assert_eq!(p.older, Some(false));
    assert_eq!(p.update, ["dxgi.dll", "OptiScaler/a.dll", "OptiScaler/nr_kernels/S/nr_engine.dll", "OptiScaler/nr_kernels/S/set.txt"]);
    assert_eq!(p.add, ["OptiScaler/newdir/n.txt"]);
    assert_eq!(p.delete, ["OptiScaler/gone/x.txt", "OptiScaler/old.dll"]);
    assert_eq!(p.restore, ["OptiScaler/old.dll"]);
    assert!(p.backup.is_empty() && !p.up_to_date);
    assert_eq!(fx.read("dxgi.dll"), "dll v2");
    assert_eq!(fx.read("OptiScaler/old.dll"), "the game's old.dll");
    assert!(!fx.there("OptiScaler/gone"));
    assert_eq!(fx.read("OptiScaler.ini"), "[Menu]\r\nShortcutKey=0x24\r\n");
    assert!(!snapshot(&fx.game).unwrap().keys().any(|k| k.ends_with(".f5old") || k.ends_with(".f5new")));
    assert_eq!(fx.record().release, "v0.1.43-Optiscaler-F5.zip");
    assert_eq!(registry::list(&fx.app).unwrap()[0].release, "v0.1.43-Optiscaler-F5.zip");

    // "Reset to preset" now starts from the new release's ini
    let req = settings::Request::Preset { preset: "d3d12".into(), addons: vec![], keep: vec![] };
    let s = settings::preview(&fx.manifest, &fx.app, None, &req).unwrap();
    assert!(s.changes.iter().any(|c| c.key == "NewKey"));

    fx.write("OptiScaler.ini", INI); // as a player who never saved
    fs::remove_file(fx.game.join("OptiScaler/OptiScaler.log")).unwrap();
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn two_updates_and_a_downgrade_then_remove() {
    let mut fx = installed(BEFORE, &[]);
    fx.update(V2, "OptiScaler-DLSSNR-F5-v0.1.43-nightly-20261230.zip");
    let p = fx.update(V3, "v0.1.44-Optiscaler-F5.zip");
    assert_eq!(p.older, Some(false));
    assert!(p.update.contains(&"OptiScaler/a.dll".to_string()));
    // old.dll is the game's own again after V2, and V3 has one: theirs is kept unless they say otherwise
    assert_eq!(fx.read("OptiScaler/old.dll"), "old v3");
    let p = fx.update(V1, "v0.1.42-Optiscaler-F5.zip");
    assert_eq!(p.older, Some(true));
    assert_eq!(fx.read("dxgi.dll"), "dll v1");
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn the_same_files_are_up_to_date() {
    let mut fx = installed(BEFORE, &[]);
    let st = fx.stage(V1);
    let p = fx.preview(&st, "v0.1.42-Optiscaler-F5.zip", &[]);
    assert!(p.up_to_date && p.update.is_empty() && p.add.is_empty() && p.delete.is_empty() && p.backup.is_empty());
    let record = fs::read(&fx.manifest).unwrap();
    assert_eq!(fx.run(&st, "v0.1.42-Optiscaler-F5.zip", &[]).unwrap(), None);
    assert_eq!(fs::read(&fx.manifest).unwrap(), record);
    // the same files under another name and from another zip: only the record moves
    let p = fx.preview(&st, "renamed.zip", &[]);
    assert!(!p.up_to_date && p.update.is_empty() && p.add.is_empty());
    let to = Target { release: "renamed.zip", sha256: Some("abc") };
    let token = change::preview(&fx.manifest, &st, &to, &HashMap::new()).unwrap().token;
    change::apply(&fx.manifest, &fx.app, &st, &to, &HashMap::new(), &token, &Logger::null(), &mut |_| {}).unwrap();
    let m = fx.record();
    assert_eq!((m.release.as_str(), m.release_sha256.as_deref()), ("renamed.zip", Some("abc")));
    let other = Target { release: "renamed.zip", sha256: Some("def") };
    assert!(!change::preview(&fx.manifest, &st, &other, &HashMap::new()).unwrap().up_to_date);
    fx.run(&st, "v0.1.42-Optiscaler-F5.zip", &[]).unwrap();
    assert!(change::same_release(&fx.manifest, "v0.1.42-Optiscaler-F5.zip", "abc").unwrap());
    assert!(!change::same_release(&fx.manifest, "v0.1.43-Optiscaler-F5.zip", "abc").unwrap());
}

#[test]
fn which_release_is_newer() {
    let o = change::older;
    assert_eq!(o("v0.1.43-Optiscaler-F5.zip", "v0.1.42-Optiscaler-F5.zip"), Some(true));
    assert_eq!(o("v0.1.43-Optiscaler-F5.zip", "OptiScaler-DLSSNR-F5-v0.1.43-nightly-20261230.zip"), Some(false));
    assert_eq!(o("OptiScaler-DLSSNR-F5-v0.1.43-nightly-20261230.zip", "v0.1.43"), Some(true));
    assert_eq!(o("v0.1.37.2", "v0.1.38"), Some(false));
    assert_eq!(o("release folder", "v0.1.38"), None);
    assert_eq!(o("v0.1.38", "my build"), None);
}

#[test]
fn what_the_player_changed_is_moved_to_the_backup_folder() {
    let mut fx = installed(&[], &[]);
    fx.write("dxgi.dll", "another mod's dxgi");
    fx.write("OptiScaler/a.dll", "a v2"); // already what the update brings
    fs::remove_file(fx.game.join("OptiScaler/same.dll")).unwrap();
    fx.write("OptiScaler/old.dll", "my old.dll"); // changed, and not in the new release
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    assert_eq!(p.backup.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["dxgi.dll"]);
    assert_eq!(p.missing, ["OptiScaler/same.dll"]);
    assert_eq!(p.stays.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["OptiScaler/old.dll"]);
    assert!(!p.update.contains(&"OptiScaler/a.dll".to_string()));
    fx.run(&st, "v2", &[]).unwrap();
    assert_eq!(fx.read("dxgi.dll"), "dll v2");
    assert_eq!(fx.read("OptiScaler/same.dll"), "same");
    assert_eq!(fx.read("OptiScaler/old.dll"), "my old.dll");
    let kept: Vec<_> = snapshot(&fx.game).unwrap().into_keys().filter(|k| k.starts_with("OptiScaler-F5 Backup/") && k.ends_with("/dxgi.dll")).collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(fx.read(&kept[0]), "another mod's dxgi");
    assert!(fx.record().entries.iter().all(|e| !matches!(e, Entry::Backup { .. })));
    let decisions = [("OptiScaler/old.dll".to_string(), Decision::Delete)].into();
    remove(&fx.manifest, &fx.app, &Logger::null(), &decisions).unwrap();
    // only what the player had changed is left, in the backup folder
    assert_eq!(fx.read(&kept[0]), "another mod's dxgi");
    assert!(!fx.there("dxgi.dll") && !fx.there("OptiScaler"));
}

#[test]
fn files_that_are_not_ours_follow_the_choice_and_a_kept_one_stays_kept() {
    let mut fx = installed(&[("OptiScaler/a.dll", "my a.dll")], &[("OptiScaler/a.dll", Choice::Keep)]);
    fx.write("OptiScaler/newdir/n.txt", "a file of mine");
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    let choice = |p: &Preview, path: &str| p.existing.iter().find(|e| e.path == path).unwrap().choice;
    assert_eq!(choice(&p, "OptiScaler/a.dll"), Choice::Keep);
    assert_eq!(choice(&p, "OptiScaler/newdir/n.txt"), Choice::Replace); // as at install
    fx.run(&st, "v2", &[]).unwrap();
    assert_eq!(fx.read("OptiScaler/a.dll"), "my a.dll");
    assert_eq!(fx.read("OptiScaler/newdir/n.txt"), "n v2");
    assert_eq!(fx.record().kept.unwrap(), ["OptiScaler/a.dll"]);
    fx.remove();
    assert_eq!(fx.read("OptiScaler/newdir/n.txt"), "a file of mine");
    assert_eq!(fx.read("OptiScaler/a.dll"), "my a.dll");
}

#[test]
fn a_record_from_before_updates_loads_and_keeps_what_is_not_ours() {
    let mut fx = installed(&[("OptiScaler/a.dll", "my a.dll")], &[("OptiScaler/a.dll", Choice::Keep)]);
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&fx.manifest).unwrap()).unwrap();
    let o = json.as_object_mut().unwrap();
    o.remove("kept");
    o.remove("release_sha256");
    fs::write(&fx.manifest, serde_json::to_vec(&json).unwrap()).unwrap();
    fx.write("OptiScaler/newdir/n.txt", "a file of mine");
    let p = fx.update(V2, "v2");
    assert!(p.existing.iter().all(|e| e.choice == Choice::Keep), "{:?}", p.existing);
    assert_eq!(fx.read("OptiScaler/newdir/n.txt"), "a file of mine");
}

#[test]
fn the_games_own_file_put_back_by_hand_is_backed_up_again() {
    let mut fx = installed(BEFORE, &[]);
    let backup = fx.record().entries.iter().find_map(|e| match e {
        Entry::Backup { path, backup_path, .. } if path == "dxgi.dll" => Some(backup_path.clone()),
        _ => None,
    });
    fs::remove_file(fx.game.join("dxgi.dll")).unwrap();
    fs::rename(fx.game.join(backup.unwrap()), fx.game.join("dxgi.dll")).unwrap();
    fx.update(V2, "v2");
    fx.remove();
    assert_eq!(fx.read("dxgi.dll"), "the game's dxgi");
    assert_eq!(fx.read("OptiScaler/old.dll"), "the game's old.dll");
}

#[test]
fn a_missing_ini_is_put_back() {
    let mut fx = installed(&[], &[]);
    fs::remove_file(fx.game.join("OptiScaler.ini")).unwrap();
    let p = fx.update(V2, "v2");
    assert!(p.add.contains(&"OptiScaler.ini".to_string()));
    assert!(fx.read("OptiScaler.ini").contains("NewKey"));
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

/// A kernels pack's set list and files stay; the set's engine follows the release.
#[test]
fn a_packs_set_list_stays_and_its_engine_is_updated() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    let app = AppDirs::new(tmp.path().join("app"));
    let manifest = game.join(MANIFEST_NAME);
    let mut fx = Fx { tmp, game, app, manifest, first: BTreeMap::new(), stages: 0 };
    fx.write("Game.exe", "exe");
    fx.first = snapshot(&fx.game).unwrap();
    let mut st = fx.stage(V1);
    st.packs.push(StagedPack { id: "p".into(), name: "S".into(), kind: f5setup_core::packs::Kind::Kernels, sha256: String::new() });
    for (name, data) in [("OptiScaler/nr_kernels/S/set.txt", "the pack's set"), ("OptiScaler/nr_kernels/S/extra.bin", "extra")] {
        let source = format!("{}p/{}", PACK_SOURCE, name);
        let at = st.path_of(&source);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, data).unwrap();
        let sha256 = f5setup_core::hashing::sha256_file(&at).unwrap();
        st.files.push(StagedFile { zip_path: source, sha256, size: data.len() as u64 });
    }
    let plan = Plan::build_with(&fx.game.join("Game.exe"), &st, "dxgi.dll", &[], "v1", &HashMap::new()).unwrap();
    apply(&plan, &st, &fx.app, &Logger::null()).unwrap();
    let p = fx.update(V2, "v2");
    assert!(!p.update.iter().any(|u| u.ends_with("set.txt")) && p.delete.iter().all(|d| !d.contains("nr_kernels")));
    assert_eq!(fx.read("OptiScaler/nr_kernels/S/set.txt"), "the pack's set");
    assert_eq!(fx.read("OptiScaler/nr_kernels/S/extra.bin"), "extra");
    assert_eq!(fx.read("OptiScaler/nr_kernels/S/nr_engine.dll"), "engine v2");
    // a release with engines only for other sets still moves this one along
    let other: &[(&str, &str)] = &[("OptiScaler.dll", "dll v2"), ("OptiScaler.ini", INI), ("OptiScaler/nr_kernels/T/nr_engine.dll", "engine of T")];
    fx.update(other, "v2b");
    assert_eq!(fx.read("OptiScaler/nr_kernels/S/nr_engine.dll"), "engine of T");
    // a release without that set leaves it whole
    fx.update(V3, "v3");
    assert!(fx.there("OptiScaler/nr_kernels/S/nr_engine.dll") && fx.there("OptiScaler/nr_kernels/S/set.txt"));
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn refusals_change_nothing() {
    let mut fx = installed(&[], &[]);
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    fx.write("OptiScaler/a.dll", "changed after the list");
    let before = fx.shot();
    let apply = |fx: &Fx, token: &str| change::apply(&fx.manifest, &fx.app, &st, &target("v2"), &HashMap::new(), token, &Logger::null(), &mut |_| {});
    assert!(apply(&fx, &p.token).is_err());
    fx.write("OptiScaler/a.dll.f5old", "somebody's");
    fs::remove_file(fx.game.join("OptiScaler/a.dll")).unwrap();
    fx.write("OptiScaler/a.dll", "a v1");
    assert!(apply(&fx, &fx.preview(&st, "v2", &[]).token).unwrap_err().to_string().contains(".f5old"));
    fs::remove_file(fx.game.join("OptiScaler/a.dll.f5old")).unwrap();
    assert_eq!(fx.read("dxgi.dll"), "dll v1");
    let mut want = before;
    want.insert("OptiScaler/a.dll".into(), fx.shot()["OptiScaler/a.dll"].clone());
    assert_eq!(fx.shot(), want);
}

/// The fixture for the fault tests: every kind of step (swap, add, delete, restore, backup of a changed file).
fn rich() -> Fx {
    let fx = installed(BEFORE, &[]);
    fx.write("OptiScaler/a.dll", "my own a.dll");
    fx
}

fn is_new(fx: &Fx) -> bool {
    fx.read("dxgi.dll") == "dll v2" && fx.read("OptiScaler/a.dll") == "a v2" && fx.read("OptiScaler/old.dll") == "the game's old.dll" && fx.there("OptiScaler/newdir/n.txt") && !fx.there("OptiScaler/gone")
}

/// Remove gives the first folder, apart from the player's changed file that the update moved to the backup folder.
fn removes_clean(fx: &Fx, ctx: &str) {
    let decisions = [("OptiScaler/a.dll".to_string(), Decision::Delete)].into();
    remove(&fx.manifest, &fx.app, &Logger::null(), &decisions).unwrap_or_else(|e| panic!("{}: {}", ctx, e));
    let after = snapshot(&fx.game).unwrap();
    let extra: Vec<&String> = after.keys().filter(|k| !fx.first.contains_key(*k)).collect();
    assert!(extra.iter().all(|k| k.starts_with("OptiScaler-F5 Backup")), "{}: {:?}", ctx, extra);
    assert!(fx.first.iter().all(|(k, v)| after.get(k) == Some(v)), "{}: {:?}", ctx, after);
}

#[test]
fn a_step_that_fails_puts_the_old_version_back() {
    for n in 1.. {
        let mut fx = rich();
        let st = fx.stage(V2);
        let before = fx.shot();
        let record = fx.record().entries;
        faults::arm(n, false);
        let res = fx.run(&st, "v2", &[]);
        if faults::disarm() {
            res.unwrap();
            assert!(n > 10, "only {} fault points", n);
            break;
        }
        match res {
            Err(Error::ApplyFailed { rolled_back: true, .. }) => {
                assert_eq!(fx.shot(), before, "step {}", n);
                let m = fx.record();
                assert!(!m.unfinished() && m.entries == record && m.release.starts_with("v0.1.42"), "step {}", n);
                fx.run(&st, "v2", &[]).unwrap();
            }
            // the update was in, only tidying failed
            Ok(Some(_)) => {
                assert!(change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap().is_some(), "step {}", n);
            }
            other => panic!("step {}: {:?}", n, other),
        }
        assert!(is_new(&fx), "step {}: {:?}", n, fx.shot());
        removes_clean(&fx, &format!("step {}", n));
    }
}

#[test]
fn a_crash_at_any_step_can_be_put_right_and_so_can_a_crash_while_doing_that() {
    for n in 1.. {
        // how Update and Remove cope, and how a second crash during the repair does
        let mut finished = false;
        for way in 0..3 {
            let mut fx = rich();
            let st = fx.stage(V2);
            let before = fx.shot();
            faults::arm(n, true);
            let res = catch_unwind(AssertUnwindSafe(|| fx.run(&st, "v2", &[])));
            if faults::disarm() {
                res.unwrap().unwrap();
                finished = true;
                break;
            }
            assert!(res.is_err(), "step {}", n);
            let m = fx.record();
            assert!(m.unfinished() && m.version == 2, "step {}", n);
            assert!(change::preview(&fx.manifest, &st, &target("v2"), &HashMap::new()).unwrap_err().to_string().contains("half-way"));
            let committed = m.update.unwrap().committed;
            match way {
                0 => {
                    assert!(change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap().is_some());
                    if committed {
                        assert!(is_new(&fx), "step {}", n);
                    } else {
                        assert_eq!(fx.shot(), before, "step {}", n);
                    }
                    fx.run(&st, "v2", &[]).unwrap();
                    assert!(is_new(&fx) && !fx.record().unfinished(), "step {}", n);
                    removes_clean(&fx, &format!("update again, step {}", n));
                }
                1 => removes_clean(&fx, &format!("remove, step {}", n)),
                _ => {
                    for k in 1.. {
                        faults::arm(k, true);
                        let res = catch_unwind(AssertUnwindSafe(|| change::recover(&fx.manifest, &fx.app, &Logger::null())));
                        if faults::disarm() {
                            res.unwrap().unwrap();
                            break;
                        }
                        if fx.record().update.is_none() {
                            break;
                        }
                    }
                    removes_clean(&fx, &format!("crashes while repairing, step {}", n));
                }
            }
        }
        if finished {
            assert!(n > 10, "only {} fault points", n);
            break;
        }
    }
}

#[test]
fn a_list_read_a_second_later_is_still_the_list() {
    let mut fx = rich();
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    std::thread::sleep(std::time::Duration::from_millis(1100)); // the backup folder is named after the time
    change::apply(&fx.manifest, &fx.app, &st, &target("v2"), &HashMap::new(), &p.token, &Logger::null(), &mut |_| {}).unwrap();
}

/// A rename is two steps on NTFS (link, then unlink): a crash between them leaves both names.
#[test]
fn a_file_left_under_both_names_is_put_right() {
    let mut fx = rich();
    let st = fx.stage(V2);
    let before = fx.shot();
    // stop where the old dll has moved aside, then make the state by hand
    for n in 1.. {
        faults::arm(n, true);
        let _ = catch_unwind(AssertUnwindSafe(|| fx.run(&st, "v2", &[])));
        faults::disarm();
        if fx.there("dxgi.dll.f5old") {
            break;
        }
        change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
    }
    let _ = fs::remove_file(fx.game.join("dxgi.dll"));
    fs::hard_link(fx.game.join("dxgi.dll.f5old"), fx.game.join("dxgi.dll")).unwrap();
    change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
    assert_eq!(fx.shot(), before);
}

const HELD: &str = ".f5held";

/// A save cut off between "the old file stepped aside" and "the new one is in".
fn set_aside(fx: &Fx, rel: &str) {
    fs::rename(fx.game.join(rel), fx.game.join(format!("{}{}", rel, HELD))).unwrap();
}

#[test]
fn an_ini_or_record_left_set_aside_is_put_back_for_update_and_remove() {
    for rel in ["OptiScaler.ini", MANIFEST_NAME] {
        let mine = "[Menu]\r\nShortcutKey=0x24\r\n";
        let mut fx = installed(BEFORE, &[]);
        fx.write("OptiScaler.ini", mine);
        set_aside(&fx, rel);
        fx.update(V2, "v2");
        assert_eq!(fx.read("OptiScaler.ini"), mine, "{}", rel);
        assert!(!fx.there(&format!("{}{}", rel, HELD)));
        set_aside(&fx, rel);
        fx.remove();
        assert_eq!(fx.read("OptiScaler.ini.f5kept"), mine, "{}", rel);
        assert!(!fx.there(&format!("{}{}", rel, HELD)) && !fx.there(MANIFEST_NAME));
    }
}

#[test]
fn a_set_aside_record_is_listed_and_the_real_file_wins() {
    let fx = installed(&[], &[]);
    let list = |fx: &Fx| registry::list(&fx.app).unwrap().iter().map(registry::state).collect::<Vec<_>>();
    set_aside(&fx, MANIFEST_NAME);
    assert_eq!(list(&fx), ["complete"]);
    // both there: the one under its own name counts, the other goes
    fx.write(&format!("OptiScaler.ini{}", HELD), "stale");
    fx.record();
    assert!(fx.read("OptiScaler.ini") != "stale" && !fx.there(&format!("OptiScaler.ini{}", HELD)));
    // a new setup over a set-aside record does not take the folder for clean
    set_aside(&fx, MANIFEST_NAME);
    assert!(matches!(fx.record().create(&fx.manifest), Err(Error::AlreadyInstalled { .. })));
}

#[test]
fn a_record_set_aside_during_a_half_done_update_is_put_back() {
    for by_remove in [false, true] {
        let mut fx = rich();
        let st = fx.stage(V2);
        let before = fx.shot();
        for n in 1.. {
            faults::arm(n, true);
            let _ = catch_unwind(AssertUnwindSafe(|| fx.run(&st, "v2", &[])));
            faults::disarm();
            if fx.record().update.is_some() && fx.there("dxgi.dll.f5old") {
                break;
            }
            change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
        }
        set_aside(&fx, MANIFEST_NAME);
        if by_remove {
            removes_clean(&fx, "set aside, then remove");
        } else {
            let done = change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap().unwrap();
            assert!(!done.finished && done.release.starts_with("v0.1.42"));
            assert_eq!(fx.shot(), before);
        }
    }
}

#[cfg(windows)]
#[test]
fn a_set_aside_file_that_cannot_move_back_is_named() {
    use std::os::windows::fs::OpenOptionsExt;
    let fx = installed(&[], &[]);
    set_aside(&fx, "OptiScaler.ini");
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(fx.game.join(format!("OptiScaler.ini{}", HELD))).unwrap();
    let said = Manifest::load(&fx.manifest).unwrap_err().to_string();
    assert!(said.contains("OptiScaler.ini.f5held") && said.contains("rename"), "{}", said);
    drop(held);
    fx.record();
    assert!(fx.there("OptiScaler.ini"));
}

/// The game's own file that is byte for byte ours, and comes back because the new release drops it.
#[test]
fn a_rollback_never_takes_an_untouched_file_that_equals_the_backup() {
    let same: &[(&str, &str)] = &[("OptiScaler/old.dll", "old v1")];
    for n in 1.. {
        let mut fx = installed(same, &[]);
        let st = fx.stage(V2);
        let before = fx.shot();
        faults::arm(n, false);
        let res = fx.run(&st, "v2", &[]);
        if faults::disarm() {
            res.unwrap();
            assert!(n > 10);
            break;
        }
        if let Err(e) = res {
            assert!(matches!(e, Error::ApplyFailed { rolled_back: true, .. }), "step {}: {}", n, e);
            assert_eq!(fx.shot(), before, "step {}", n);
        }
    }
    // a crash, then a crash at every step of the rollback, which is run again
    for n in 1.. {
        let mut finished = false;
        for k in 1.. {
            let mut fx = installed(same, &[]);
            let st = fx.stage(V2);
            let before = fx.shot();
            faults::arm(n, true);
            let res = catch_unwind(AssertUnwindSafe(|| fx.run(&st, "v2", &[])));
            if faults::disarm() {
                res.unwrap().unwrap();
                finished = true;
                break;
            }
            let committed = fx.record().update.unwrap().committed;
            faults::arm(k, true);
            let res = catch_unwind(AssertUnwindSafe(|| change::recover(&fx.manifest, &fx.app, &Logger::null())));
            let through = faults::disarm();
            if through {
                res.unwrap().unwrap();
            }
            change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
            if !committed {
                assert_eq!(fx.shot(), before, "step {}, repair step {}", n, k);
            }
            if through {
                break;
            }
        }
        if finished {
            break;
        }
    }
}

#[test]
fn a_renamed_game_that_still_has_a_backup_under_the_old_name_can_be_updated() {
    let mut fx = installed(BEFORE, &[]);
    // as after Configure when the game's dxgi.dll could not be put back at once
    let mut m = fx.record();
    fs::rename(fx.game.join("dxgi.dll"), fx.game.join("winmm.dll")).unwrap();
    for e in &mut m.entries {
        if let Entry::Add { path, .. } = e {
            if path == "dxgi.dll" {
                *path = "winmm.dll".into();
            }
        }
    }
    m.proxy_name = "winmm.dll".into();
    m.other_proxies = vec!["dxgi.dll".into()];
    m.save(&fx.manifest).unwrap();
    fx.update(V2, "v2");
    assert_eq!(fx.read("winmm.dll"), "dll v2");
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn a_file_written_during_the_update_is_kept_beside_under_a_free_name() {
    let mut fx = rich();
    let st = fx.stage(V2);
    fx.write("dxgi.dll.f5kept", "an earlier one");
    for n in 1.. {
        faults::arm(n, true);
        let _ = catch_unwind(AssertUnwindSafe(|| fx.run(&st, "v2", &[])));
        faults::disarm();
        if fx.there("dxgi.dll.f5old") && fx.there("dxgi.dll") && fx.read("dxgi.dll") == "dll v2" {
            break;
        }
        change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
    }
    fx.write("dxgi.dll", "written by someone");
    change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
    assert_eq!(fx.read("dxgi.dll"), "dll v1");
    assert_eq!(fx.read("dxgi.dll.f5kept"), "an earlier one");
    assert_eq!(fx.read("dxgi.dll.f5kept2"), "written by someone");
}

#[test]
fn a_folder_deleted_by_hand_is_made_again_for_a_file_that_returns() {
    let mut fx = installed(BEFORE, &[]);
    fs::remove_dir_all(fx.game.join("OptiScaler")).unwrap();
    // nothing else of this release goes into the folder, so only the returning file can make it
    let bare: &[(&str, &str)] = &[("OptiScaler.dll", "dll v2"), ("OptiScaler.ini", INI)];
    let p = fx.update(bare, "v2");
    assert_eq!(p.restore, ["OptiScaler/old.dll"]);
    assert_eq!(fx.read("OptiScaler/old.dll"), "the game's old.dll");
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn streamline_files_stay_when_a_release_brings_none_and_follow_it_when_it_does() {
    let with: &[(&str, &str)] = &[("OptiScaler.dll", "dll v4"), ("OptiScaler.ini", INI), ("OptiScaler/streamline/sl.a.dll", "a v4"), ("OptiScaler/streamline/sl.b.dll", "b v4")];
    let less: &[(&str, &str)] = &[("OptiScaler.dll", "dll v5"), ("OptiScaler.ini", INI), ("OptiScaler/streamline/sl.a.dll", "a v5")];
    let none: &[(&str, &str)] = &[("OptiScaler.dll", "dll v6"), ("OptiScaler.ini", INI)];
    let mut fx = installed(&[], &[]);
    fx.update(with, "v4");
    let p = fx.update(none, "v6");
    assert_eq!(p.stays.iter().map(|l| (l.path.as_str(), l.why.as_str())).collect::<Vec<_>>(), [
        ("OptiScaler/streamline/sl.a.dll", "this release does not bring it"),
        ("OptiScaler/streamline/sl.b.dll", "this release does not bring it"),
    ]);
    assert!(p.delete.iter().all(|d| !d.contains("streamline")));
    assert!(fx.there("OptiScaler/streamline/sl.a.dll") && fx.there("OptiScaler/streamline/sl.b.dll"));
    let p = fx.update(less, "v5");
    assert!(p.delete.contains(&"OptiScaler/streamline/sl.b.dll".to_string()));
    assert_eq!(fx.read("OptiScaler/streamline/sl.a.dll"), "a v5");
    fx.update(none, "v6");
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn a_file_taken_out_without_its_original_is_warned_about() {
    let mut fx = installed(BEFORE, &[]);
    let backup = fx.record().entries.iter().find_map(|e| match e {
        Entry::Backup { path, backup_path, .. } if path == "OptiScaler/old.dll" => Some(backup_path.clone()),
        _ => None,
    });
    fs::remove_file(fx.game.join(backup.unwrap())).unwrap();
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    assert!(p.warnings.iter().any(|w| w.starts_with("OptiScaler/old.dll") && w.contains("cannot be put back")), "{:?}", p.warnings);
}

#[cfg(windows)]
#[test]
fn a_file_that_something_holds_is_said_to_be_in_use() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut fx = installed(&[], &[]);
    let st = fx.stage(V2);
    let held = fs::OpenOptions::new().read(true).share_mode(0).open(fx.game.join("OptiScaler/a.dll")).unwrap();
    let said = change::preview(&fx.manifest, &st, &target("v2"), &HashMap::new()).unwrap_err().to_string();
    assert_eq!(said, "OptiScaler/a.dll is in use. Close the game, its launcher and any overlay, then try again.");
    drop(held);
    // held so that it can be read but not renamed: the swap refuses it
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(fx.game.join("OptiScaler/a.dll")).unwrap();
    let before = fx.shot();
    let e = fx.run(&st, "v2", &[]).unwrap_err().to_string();
    assert_eq!(e, "OptiScaler/a.dll is in use. Close the game, its launcher and any overlay, then try again.");
    assert_eq!(fx.shot(), before);
    drop(held);
}

fn junction(link: &std::path::Path, to: &std::path::Path) {
    let plain = |p: &std::path::Path| p.components().collect::<PathBuf>(); // cmd reads "/x" as a switch
    let st = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(plain(link)).arg(plain(to)).output().unwrap();
    assert!(st.status.success(), "mklink failed: {}", String::from_utf8_lossy(&st.stdout));
}

#[cfg(windows)]
#[test]
fn nothing_is_written_or_taken_through_a_junction() {
    let mut fx = installed(&[], &[]);
    let shared = fx.tmp.path().join("shared");
    fs::create_dir_all(shared.join("gone")).unwrap();
    fs::create_dir_all(shared.join("newdir")).unwrap();
    fs::write(shared.join("gone/x.txt"), "x v1").unwrap();
    fs::remove_dir_all(fx.game.join("OptiScaler/gone")).unwrap();
    junction(&fx.game.join("OptiScaler/gone"), &shared.join("gone")); // files that would go
    junction(&fx.game.join("OptiScaler/newdir"), &shared.join("newdir")); // a new file
    let was = snapshot(&shared).unwrap();
    let p = fx.update(V2, "v2");
    assert_eq!(p.left_out.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["OptiScaler/newdir/n.txt"]);
    assert!(p.delete.iter().all(|d| !d.contains("gone")));
    assert_eq!(snapshot(&shared).unwrap(), was);
}

#[cfg(windows)]
#[test]
fn a_junction_made_during_the_update_is_not_written_through() {
    let mut fx = installed(&[], &[]);
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    let (set, shared) = (fx.game.join("OptiScaler/nr_kernels/S"), fx.tmp.path().join("shared"));
    let (mut was, mut made) = (BTreeMap::new(), false);
    let res = change::apply(&fx.manifest, &fx.app, &st, &target("v2"), &HashMap::new(), &p.token, &Logger::null(), &mut |p| {
        // after the last new file is written, before the first one moves
        if p.tag != "COPY" && !made {
            made = true;
            fs::rename(&set, &shared).unwrap();
            junction(&set, &shared);
            was = snapshot(&shared).unwrap();
        }
    });
    assert!(made && res.unwrap_err().to_string().contains("link"));
    assert_eq!(snapshot(&shared).unwrap(), was);
    assert_eq!(fx.read("dxgi.dll"), "dll v1");
}

#[cfg(windows)]
#[test]
fn a_target_that_is_itself_a_link_is_refused() {
    let mut fx = installed(&[], &[]);
    let st = fx.stage(V2);
    let other = fx.tmp.path().join("elsewhere.dll");
    fs::write(&other, "a v1").unwrap();
    fs::remove_file(fx.game.join("OptiScaler/a.dll")).unwrap();
    // a file link needs a Windows setting; where it is off, the link is to a folder
    if std::os::windows::fs::symlink_file(&other, fx.game.join("OptiScaler/a.dll")).is_err() {
        eprintln!("no file links on this PC, using a junction");
        junction(&fx.game.join("OptiScaler/a.dll"), fx.tmp.path());
    }
    let said = change::preview(&fx.manifest, &st, &target("v2"), &HashMap::new()).unwrap_err().to_string();
    assert!(said.contains("a folder or link"), "{}", said);
    assert_eq!(fs::read_to_string(&other).unwrap(), "a v1");
}

#[cfg(windows)]
#[test]
fn a_running_game_is_refused_by_update_and_repair() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut fx = installed(&[], &[]);
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    let apply = |fx: &Fx| change::apply(&fx.manifest, &fx.app, &st, &target("v2"), &HashMap::new(), &p.token, &Logger::null(), &mut |_| {});
    let run = || fs::OpenOptions::new().read(true).share_mode(1).open(fx.game.join("Game.exe")).unwrap();
    let running = run();
    assert!(fx.preview(&st, "v2", &[]).game_running);
    assert!(matches!(apply(&fx), Err(Error::GameRunning { .. })));
    assert_eq!(fx.read("dxgi.dll"), "dll v1");
    drop(running);
    faults::arm(8, true);
    let _ = catch_unwind(AssertUnwindSafe(|| apply(&fx)));
    faults::disarm();
    assert!(fx.record().update.is_some());
    let running = run();
    assert!(matches!(change::recover(&fx.manifest, &fx.app, &Logger::null()), Err(Error::GameRunning { .. })));
    assert!(fx.record().update.is_some());
    drop(running);
}

#[test]
fn a_file_written_after_the_list_was_checked_does_not_move() {
    let mut fx = installed(&[], &[]);
    let st = fx.stage(V2);
    let p = fx.preview(&st, "v2", &[]);
    let dll = fx.game.join("dxgi.dll");
    let res = change::apply(&fx.manifest, &fx.app, &st, &target("v2"), &HashMap::new(), &p.token, &Logger::null(), &mut |p| {
        if p.tag == "COPY" && p.path == "dxgi.dll" {
            fs::write(&dll, "written just now").unwrap();
        }
    });
    assert!(res.unwrap_err().to_string().contains("changed while the change ran"));
    assert_eq!(fx.read("dxgi.dll"), "written just now");
    assert_eq!(fx.read("OptiScaler/a.dll"), "a v1");
}

#[test]
fn not_enough_free_space_changes_nothing() {
    let mut fx = installed(&[], &[]);
    let mut st = fx.stage(V2);
    for f in &mut st.files {
        f.size = 1 << 55;
    }
    let before = fx.shot();
    let e = fx.run(&st, "v2", &[]).unwrap_err().to_string();
    assert!(e.contains("free space"), "{}", e);
    assert_eq!(fx.shot(), before);
}

#[test]
fn a_read_only_old_file_is_replaced_and_deleted() {
    let mut fx = installed(&[], &[]);
    for rel in ["dxgi.dll", "OptiScaler/gone/x.txt"] {
        let mut perm = fs::metadata(fx.game.join(rel)).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(fx.game.join(rel), perm).unwrap();
    }
    fx.update(V2, "v2");
    assert_eq!(fx.read("dxgi.dll"), "dll v2");
    assert!(!fx.there("dxgi.dll.f5old") && !fx.there("OptiScaler/gone"));
}
