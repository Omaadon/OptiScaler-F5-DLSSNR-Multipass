//! Extras of a game that is set up already: adding, taking out and replacing optional packs, and choosing what the
//! game uses of them. Made-up releases and packs; nothing goes online.
#![cfg(windows)]
use f5setup_core::change::{self, Extras, Preview, Target};
use f5setup_core::hashing::{sha256_bytes, sha256_file};
use f5setup_core::nvfp4::Need;
use f5setup_core::package::{StagedFile, StagedPack};
use f5setup_core::packs::{self, Kind, PackOffer};
use f5setup_core::plan::{Choice, IniSetting};
use f5setup_core::settings::{self, faults, Request};
use f5setup_core::snapshot::snapshot;
use f5setup_core::*;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

const INI: &str = "[Menu]\r\nShortcutKey=auto\r\n\r\n[DlssNr]\r\n; which set\r\nKernelSet=auto\r\nWeightsSetB=auto\r\n";
const INT8: &str = "INT8 (RTX 30+)";
const FP8: &str = "FP8 (RTX 30+)";
const RTX20: &str = "INT8 (RTX 20)";

const SHARED: (&str, &str) = ("int8/shared.cubin", "shared kernel");
const ONLY_INT8: (&str, &str) = ("int8/only.sm86.cubin", "only int8 uses this");
const ONLY_FP8: (&str, &str) = ("fp8/only.sm86.cubin", "only fp8");

fn line(key: &str, name: &str, data: &str) -> String {
    format!("{}={}|{}|00000000\r\n", key, name, data.len())
}

fn set_list(engine: &str, files_from: bool, files: &[(&str, &str)]) -> String {
    let mut s = format!("# a set\r\nformat=1\r\nengine={}\r\nengine_dll=nr_engine.dll\r\n", engine);
    if files_from {
        s.push_str("files_from=nvfp4\r\n");
    }
    for (i, f) in files.iter().enumerate() {
        s.push_str(&line(&format!("file.{}", i), f.0, f.1));
    }
    s
}

fn release(v: &str) -> Vec<(String, String)> {
    let mut r = vec![
        ("OptiScaler.dll".into(), format!("dll {v}")),
        ("OptiScaler.ini".into(), INI.to_string()),
        (format!("OptiScaler/nr_kernels/{INT8}/set.txt"), set_list("int8", true, &[SHARED, ONLY_INT8])),
        (format!("OptiScaler/nr_kernels/{INT8}/nr_engine.dll"), format!("engine {v}")),
        (format!("OptiScaler/nr_kernels/{FP8}/set.txt"), set_list("fp8", true, &[SHARED, ONLY_FP8])),
        (format!("OptiScaler/nr_kernels/{FP8}/nr_engine.dll"), format!("engine {v}")),
    ];
    r.sort();
    r
}

/// A pack as a release offers it, with what its zip holds.
#[derive(Clone)]
struct Spec {
    offer: PackOffer,
    files: Vec<(String, String)>,
    /// wilsjo2's files it needs.
    needs: Vec<(&'static str, &'static str)>,
}

fn spec(id: &str, kind: Kind, name: &str, files: Vec<(String, String)>, needs: Vec<(&'static str, &'static str)>) -> Spec {
    let nvfp4: Vec<Need> = needs.iter().map(|n| (n.0.to_string(), n.1.len() as u64, format!("{:08X}", crc32fast::hash(n.1.as_bytes())))).collect();
    let sha256 = if kind == Kind::Builtin { String::new() } else { sha256_bytes(format!("{:?}", files).as_bytes()) };
    let offer = PackOffer { id: id.into(), kind, name: name.into(), about: String::new(), unpacked: 0, zip: String::new(), size: 0, sha256, url: String::new(), nvfp4, blocked: None, downloaded: true };
    Spec { offer, files, needs }
}

fn int8() -> Spec {
    let dir = format!("OptiScaler/nr_kernels/{INT8}");
    let mut list = set_list("int8", true, &[SHARED, ONLY_INT8]);
    list.push_str(&line("fileb.0", "modelB/m.bin", "model b"));
    spec(
        "int8-rtx30",
        Kind::Kernels,
        INT8,
        vec![(format!("{dir}/set.txt"), list), (format!("{dir}/modelB/m.bin"), "model b".into()), (format!("{dir}/nr_engine.dll"), "an older engine".into())],
        vec![SHARED, ONLY_INT8],
    )
}

/// A set with a folder of its own and its own files.
fn rtx20() -> Spec {
    let dir = format!("OptiScaler/nr_kernels/{RTX20}");
    spec(
        "int8-rtx20",
        Kind::Kernels,
        RTX20,
        vec![
            (format!("{dir}/set.txt"), set_list("int8", false, &[("k.sm75.cubin", "rtx 20 kernel")])),
            (format!("{dir}/k.sm75.cubin"), "rtx 20 kernel".into()),
            (format!("{dir}/nr_engine.dll"), "an older engine".into()),
        ],
        vec![],
    )
}

fn fp8() -> Spec {
    spec("fp8-rtx30", Kind::Builtin, FP8, vec![], vec![SHARED, ONLY_FP8])
}

fn weights(files: &[(&str, &str)]) -> Spec {
    spec("weights", Kind::Weights, "Model weights", files.iter().map(|f| (format!("nr_weights/{}", f.0), f.1.to_string())).collect(), vec![])
}

const W1: &[(&str, &str)] = &[("Real/WEIGHTS_CC_SMALL_FP8.A.diff", "weights one"), ("Real/notes.txt", "notes"), ("README.txt", "about")];
const W2: &[(&str, &str)] = &[("Real/WEIGHTS_CC_SMALL_FP8.A.diff", "weights two"), ("README.txt", "about")];

fn all() -> Vec<Spec> {
    vec![int8(), rtx20(), fp8(), weights(W1)]
}

struct Fx {
    tmp: tempfile::TempDir,
    game: PathBuf,
    app: AppDirs,
    manifest: PathBuf,
    first: BTreeMap<String, String>,
    stages: usize,
}

impl Fx {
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
    fn set_file(&self, set: &str, file: &str) -> String {
        format!("OptiScaler/nr_kernels/{set}/{file}")
    }
    fn nvfp4(&self, f: (&str, &str)) -> bool {
        self.there(&format!("OptiScaler/nvfp4/{}", f.0))
    }
    fn record(&self) -> Manifest {
        Manifest::load(&self.manifest).unwrap()
    }
    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.record().packs.unwrap().into_iter().map(|p| p.id).collect();
        ids.sort();
        ids
    }
    fn shot(&self) -> BTreeMap<String, String> {
        let mut s = snapshot(&self.game).unwrap();
        s.remove(MANIFEST_NAME);
        s
    }
    fn folder(&mut self) -> PathBuf {
        self.stages += 1;
        let to = self.tmp.path().join(format!("s{}", self.stages));
        fs::create_dir_all(&to).unwrap();
        to
    }
    fn release(&mut self, v: &str) -> StagedPackage {
        let to = self.folder();
        let zip = self.tmp.path().join(format!("r{}.zip", self.stages));
        let mut z = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for (n, d) in release(v) {
            z.start_file(n, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(d.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        Package::open(&zip).unwrap().stage(&to.join("zip"), |_| true).unwrap()
    }
    /// What the app unpacks before the change list: the picked packs, and wilsjo2's files the game lacks.
    fn stage(&mut self, picked: &[Spec]) -> StagedPackage {
        let mut st = StagedPackage { root: self.folder(), files: vec![], skipped: vec![], packs: vec![] };
        let add = |st: &mut StagedPackage, source: String, data: &str| {
            if st.files.iter().any(|f| f.zip_path == source) {
                return;
            }
            let at = st.path_of(&source);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(&at, data).unwrap();
            st.files.push(StagedFile { zip_path: source, sha256: sha256_file(&at).unwrap(), size: data.len() as u64 });
        };
        for p in picked {
            st.packs.push(StagedPack { id: p.offer.id.clone(), name: p.offer.name.clone(), kind: p.offer.kind, sha256: p.offer.sha256.clone() });
            for (n, d) in &p.files {
                add(&mut st, format!("pack:{}/{}", p.offer.id, n), d);
            }
            for f in &p.needs {
                if !self.nvfp4(*f) {
                    add(&mut st, format!("nvfp4:OptiScaler/nvfp4/{}", f.0), f.1);
                    if !self.there("OptiScaler/nvfp4/LICENSE.txt") {
                        add(&mut st, "nvfp4:OptiScaler/nvfp4/LICENSE.txt".into(), "his licence");
                    }
                }
            }
        }
        st
    }
    /// The page: `offered` is what it lists, `add` and `remove` ids.
    fn ask(offered: &[Spec], add: &[&str], remove: &[&str]) -> (Extras, Vec<Spec>) {
        let picked = offered.iter().filter(|p| add.contains(&p.offer.id.as_str())).cloned().collect();
        let ask = Extras { offered: offered.iter().map(|p| p.offer.clone()).collect(), add: add.iter().map(|s| s.to_string()).collect(), remove: remove.iter().map(|s| s.to_string()).collect() };
        (ask, picked)
    }
    fn preview(&mut self, offered: &[Spec], add: &[&str], remove: &[&str]) -> Result<Preview> {
        let (ask, picked) = Fx::ask(offered, add, remove);
        let st = self.stage(&picked);
        change::extras_preview(&self.manifest, &st, &ask, &HashMap::new())
    }
    fn run(&self, st: &StagedPackage, ask: &Extras) -> Result<Option<String>> {
        let p = change::extras_preview(&self.manifest, st, ask, &HashMap::new())?;
        change::extras_apply(&self.manifest, &self.app, st, ask, &HashMap::new(), &p.token, &Logger::null(), &mut |_| {})
    }
    fn extras(&mut self, offered: &[Spec], add: &[&str], remove: &[&str]) -> Preview {
        let (ask, picked) = Fx::ask(offered, add, remove);
        let st = self.stage(&picked);
        let p = change::extras_preview(&self.manifest, &st, &ask, &HashMap::new()).unwrap();
        assert_eq!(self.run(&st, &ask).unwrap(), None);
        let m = self.record();
        assert!(!m.unfinished() && m.version == 1);
        assert!(!snapshot(&self.game).unwrap().keys().any(|k| k.ends_with(".f5old") || k.ends_with(".f5new")));
        p
    }
    fn update(&mut self, v: &str) {
        let st = self.release(v);
        let t = Target { release: v, sha256: None };
        let p = change::preview(&self.manifest, &st, &t, &HashMap::new()).unwrap();
        change::apply(&self.manifest, &self.app, &st, &t, &HashMap::new(), &p.token, &Logger::null(), &mut |_| {}).unwrap();
    }
    fn remove_all(&self) {
        remove(&self.manifest, &self.app, &Logger::null(), &HashMap::new()).unwrap();
    }
    fn set_ini(&self, key: &str, value: &str) {
        let ini = self.read("OptiScaler.ini").replace(&format!("{key}=auto"), &format!("{key}={value}"));
        self.write("OptiScaler.ini", &ini);
    }
}

/// v1 installed, without extras, into a folder that had `before`.
fn installed_over(before: &[(&str, &str)]) -> Fx {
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
    let st = fx.release("v1");
    let plan = Plan::build_with(&fx.game.join("Game.exe"), &st, "dxgi.dll", &[], "v1", &HashMap::new()).unwrap();
    apply(&plan, &st, &fx.app, &Logger::null()).unwrap();
    fx
}

fn installed() -> Fx {
    installed_over(&[])
}

fn junction(link: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let st = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link.to_string_lossy().replace('/', "\\"))
        .arg(target.to_string_lossy().replace('/', "\\"))
        .output()
        .unwrap();
    assert!(st.status.success(), "mklink failed: {}", String::from_utf8_lossy(&st.stdout));
}

fn has_note(p: &Preview, part: &str) -> bool {
    p.notes.iter().any(|n| n.contains(part))
}

#[test]
fn extras_are_added_with_the_releases_engine_and_survive_an_update() {
    let mut fx = installed();
    let bare = fx.shot();
    let p = fx.extras(&all(), &["int8-rtx20", "weights"], &[]);
    assert!(p.add.contains(&fx.set_file(RTX20, "set.txt")) && p.delete.is_empty() && p.from == p.to);
    // the engine is the release's, not the pack's older one, and the record says so
    assert_eq!(fx.read(&fx.set_file(RTX20, "nr_engine.dll")), "engine v1");
    let engine = fx.set_file(RTX20, "nr_engine.dll");
    assert!(fx.record().entries.iter().any(|e| matches!(e, Entry::Add { path, source, .. } if *path == engine && *source == engine)));
    assert_eq!(fx.read("OptiScaler/nr_weights/Real/notes.txt"), "notes");
    assert_eq!(fx.ids(), ["int8-rtx20", "weights"]);
    assert_eq!(fx.record().release, "v1");
    assert_ne!(fx.shot(), bare);
    // the same again is nothing
    assert!(fx.preview(&all(), &[], &[]).unwrap().up_to_date);

    fx.update("v2");
    assert_eq!(fx.read(&engine), "engine v2");
    assert!(fx.there(&fx.set_file(RTX20, "k.sm75.cubin")) && fx.there("OptiScaler/nr_weights/Real/notes.txt"));
    assert_eq!(fx.ids(), ["int8-rtx20", "weights"]);
    // and extras after an update
    fx.extras(&all(), &["int8-rtx30"], &["int8-rtx20"]);
    assert!(!fx.there(&format!("OptiScaler/nr_kernels/{RTX20}")) && fx.there(&fx.set_file(INT8, "modelB/m.bin")));
    assert_eq!(fx.read(&fx.set_file(INT8, "nr_engine.dll")), "engine v2");
    fx.remove_all();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn taking_extras_out_gives_the_folder_without_them_back() {
    let mut fx = installed();
    let bare = fx.shot();
    fx.extras(&all(), &["int8-rtx20", "weights"], &[]);
    // offline: no list at all
    let p = fx.extras(&[], &[], &["int8-rtx20", "weights"]);
    assert!(p.add.is_empty() && p.delete.len() == 6);
    assert!(has_note(&p, &format!("If the release has its own version of \"{RTX20}\"")));
    assert_eq!(fx.shot(), bare);
    assert!(fx.ids().is_empty());
}

#[test]
fn a_newer_pack_replaces_the_old_one_and_takes_out_what_it_no_longer_has() {
    let mut fx = installed();
    fx.extras(&[weights(W1)], &["weights"], &[]);
    let newer = [weights(W2)];
    let p = fx.extras(&newer, &["weights"], &[]);
    assert_eq!(p.update, ["OptiScaler/nr_weights/Real/WEIGHTS_CC_SMALL_FP8.A.diff"]);
    assert_eq!(p.delete, ["OptiScaler/nr_weights/Real/notes.txt"]);
    assert_eq!(fx.record().packs.unwrap()[0].sha256, newer[0].offer.sha256);
}

#[test]
fn files_of_wilsjo_stay_while_something_needs_them() {
    let mut fx = installed();
    let bare = fx.shot();
    fx.extras(&all(), &["int8-rtx30"], &[]);
    fx.extras(&all(), &["fp8-rtx30"], &[]);
    assert!(fx.nvfp4(SHARED) && fx.nvfp4(ONLY_INT8) && fx.nvfp4(ONLY_FP8));
    let p = fx.extras(&all(), &[], &["int8-rtx30"]);
    assert!(fx.nvfp4(SHARED) && !fx.nvfp4(ONLY_INT8) && fx.nvfp4(ONLY_FP8), "{:?}", p.delete);
    assert!(fx.there("OptiScaler/nvfp4/LICENSE.txt"));
    // the whole set folder went, also the release's own files there; the next update brings the release's back
    assert!(!fx.there(&format!("OptiScaler/nr_kernels/{INT8}")));
    fx.extras(&all(), &[], &["fp8-rtx30"]);
    assert!(!fx.there("OptiScaler/nvfp4"));
    fx.update("v1b");
    assert_eq!(fx.read(&fx.set_file(INT8, "nr_engine.dll")), "engine v1b");
    assert_ne!(fx.shot(), bare);
    fx.remove_all();
    assert_eq!(snapshot(&fx.game).unwrap(), fx.first);
}

#[test]
fn a_set_the_game_uses_keeps_its_files_and_one_that_goes_is_named() {
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx30"], &[]);
    // FP8 is the release's own set, not ticked; the game is told to use it
    fx.write("OptiScaler/nvfp4/fp8/only.sm86.cubin", ONLY_FP8.1);
    fx.set_ini("KernelSet", FP8);
    let ini = fx.read("OptiScaler.ini");
    let p = fx.extras(&all(), &[], &["int8-rtx30"]);
    assert!(fx.nvfp4(SHARED) && !fx.nvfp4(ONLY_INT8), "{:?}", p.delete);
    assert!(p.warnings.is_empty());
    assert_eq!(fx.read("OptiScaler.ini"), ini);

    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx20", "weights"], &[]);
    fx.set_ini("KernelSet", RTX20);
    fx.set_ini("WeightsSetB", "Real");
    let ini = fx.read("OptiScaler.ini");
    let p = fx.extras(&all(), &[], &["int8-rtx20", "weights"]);
    assert!(p.warnings.iter().any(|w| w.contains(RTX20)) && p.warnings.iter().any(|w| w.contains("\"Real\"")), "{:?}", p.warnings);
    assert_eq!(fx.read("OptiScaler.ini"), ini);
}

#[test]
fn a_set_of_the_players_own_keeps_what_its_list_names() {
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx30"], &[]);
    fx.write("OptiScaler/nr_kernels/Mine/set.txt", &set_list("int8", true, &[ONLY_INT8]));
    fx.write(&fx.set_file(INT8, "mine.bin"), "by hand");
    let p = fx.extras(&all(), &[], &["int8-rtx30"]);
    assert!(!fx.nvfp4(SHARED) && fx.nvfp4(ONLY_INT8), "{:?}", p.delete);
    assert!(p.notes.iter().all(|n| !n.contains("all stay")), "{:?}", p.notes);
    // a file added by hand stays in the folder of a set that goes
    assert_eq!(fx.read(&fx.set_file(INT8, "mine.bin")), "by hand");
    assert!(!fx.there(&fx.set_file(INT8, "set.txt")));
    // what was left over goes with the next change, and is listed
    fs::remove_dir_all(fx.game.join("OptiScaler/nr_kernels/Mine")).unwrap();
    let p = fx.extras(&all(), &["weights"], &[]);
    assert!(p.delete.contains(&format!("OptiScaler/nvfp4/{}", ONLY_INT8.0)), "{:?}", p.delete);
    assert!(!fx.there("OptiScaler/nvfp4"));

    // a list that cannot be read keeps everything
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx30"], &[]);
    fx.write("OptiScaler/nr_kernels/Mine/set.txt", "no equals sign");
    let p = fx.extras(&all(), &[], &["int8-rtx30"]);
    assert!(fx.nvfp4(SHARED) && fx.nvfp4(ONLY_INT8));
    assert!(has_note(&p, "\"Mine\""), "{:?}", p.notes);
}

#[test]
fn a_hostile_or_broken_set_list_keeps_all_of_wilsjos_files() {
    for bad in ["file.0=../../x|1|00000000", "file.0=C:/x|1|00000000", "packb.0=a|much|00000000", "no equals sign"] {
        let mut fx = installed();
        fx.extras(&all(), &["int8-rtx30", "fp8-rtx30"], &[]);
        fx.write(&fx.set_file(FP8, "set.txt"), bad);
        // changed, so no longer the setup's own
        let p = fx.extras(&all(), &[], &["int8-rtx30"]);
        assert!(fx.nvfp4(SHARED) && fx.nvfp4(ONLY_INT8), "{bad}");
        assert!(has_note(&p, FP8), "{:?}", p.notes);
    }
}

#[test]
fn a_changed_file_goes_to_the_backup_folder_and_an_original_comes_back() {
    let original = "OptiScaler/nr_weights/Real/notes.txt";
    let mut fx = installed_over(&[(original, "the player's notes")]);
    let bare = fx.shot();
    fx.extras(&all(), &["weights"], &[]);
    assert_eq!(fx.read(original), "notes");
    let diff = "OptiScaler/nr_weights/Real/WEIGHTS_CC_SMALL_FP8.A.diff";
    fx.write(diff, "tuned by hand");
    let p = fx.extras(&all(), &[], &["weights"]);
    assert!(p.backup.iter().any(|l| l.path == diff), "{:?}", p.backup);
    assert_eq!(p.restore, [original]);
    assert_eq!(fx.read(original), "the player's notes");
    assert!(!fx.there(diff));
    let kept = fx.shot().keys().filter(|k| k.starts_with("OptiScaler-F5 Backup/") && k.ends_with("A.diff")).count();
    assert_eq!(kept, 1);
    assert_ne!(fx.shot(), bare); // the changed file stays in the backup folder
}

#[test]
fn without_an_engine_dll_of_the_releases_a_new_set_is_refused() {
    let mut fx = installed();
    for set in [INT8, FP8] {
        fx.write(&fx.set_file(set, "nr_engine.dll"), "somebody else's");
    }
    let before = fx.shot();
    let e = fx.preview(&all(), &["int8-rtx20"], &[]).unwrap_err();
    assert_eq!(e.to_string(), "Press Update for this game first, then add extras.");
    assert_eq!(fx.shot(), before);
    // weights need none
    fx.extras(&all(), &["weights"], &[]);
}

#[test]
fn an_older_record_is_read_from_its_files() {
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx20", "int8-rtx30", "weights"], &[]);
    let mut m = fx.record();
    m.packs = None;
    m.save(&fx.manifest).unwrap();
    let ids = |offered: &[Spec]| {
        let offers: Vec<PackOffer> = offered.iter().map(|p| p.offer.clone()).collect();
        let mut ids: Vec<String> = packs::in_game(&fx.record(), &fx.game, &offers).into_iter().map(|p| p.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(&[]), ["int8-rtx20", "int8-rtx30", "weights"]);
    // FP8 has no files of a pack: in once wilsjo2's files for it are there
    assert_eq!(ids(&[fp8()]), ["int8-rtx20", "int8-rtx30", "weights"]);
    fx.write("OptiScaler/nvfp4/fp8/only.sm86.cubin", ONLY_FP8.1);
    assert!(ids(&[fp8()]).contains(&"fp8-rtx30".to_string()));
    // offline it cannot be told what else needs wilsjo2's files: they stay, and the record stays as it was
    let p = fx.extras(&[], &[], &["int8-rtx30"]);
    assert!(fx.nvfp4(SHARED) && fx.nvfp4(ONLY_INT8));
    assert!(has_note(&p, "nvfp4 files all stay"));
    assert!(fx.record().packs.is_none());
}

#[test]
fn what_was_not_offered_or_is_not_in_the_game_is_refused() {
    let mut fx = installed();
    let before = fx.shot();
    assert!(fx.preview(&all(), &[], &["weights"]).is_err());
    let (mut ask, picked) = Fx::ask(&all(), &["weights"], &[]);
    let st = fx.stage(&picked);
    ask.offered.clear();
    assert!(change::extras_preview(&fx.manifest, &st, &ask, &HashMap::new()).is_err());
    // a pack may not write outside its folders
    let mut evil = weights(W1);
    evil.files.push(("OptiScaler/plugins/x.txt".into(), "x".into()));
    assert!(fx.preview(&[evil], &["weights"], &[]).is_err());
    // and a list checked before something changed is not carried out
    let (ask, picked) = Fx::ask(&all(), &["weights"], &[]);
    let st = fx.stage(&picked);
    let p = change::extras_preview(&fx.manifest, &st, &ask, &HashMap::new()).unwrap();
    fx.write("OptiScaler/nr_weights/README.txt", "new since");
    let res = change::extras_apply(&fx.manifest, &fx.app, &st, &ask, &HashMap::new(), &p.token, &Logger::null(), &mut |_| {});
    assert!(res.is_err());
    fs::remove_dir_all(fx.game.join("OptiScaler/nr_weights")).unwrap();
    assert_eq!(fx.shot(), before);
}

#[test]
fn nothing_is_written_or_deleted_through_a_link() {
    let mut fx = installed();
    let shared = fx.tmp.path().join("shared");
    junction(&fx.game.join("OptiScaler/nr_weights"), &shared);
    let p = fx.extras(&all(), &["weights"], &[]);
    assert_eq!(p.left_out.len(), 3);
    assert_eq!(snapshot(&shared).unwrap(), BTreeMap::new());
    assert!(fx.ids().is_empty());

    // a link put there after the pack went in: its files stay, and so does the tick
    let mut fx = installed();
    fx.extras(&all(), &["weights"], &[]);
    let moved = fx.tmp.path().join("moved");
    fs::rename(fx.game.join("OptiScaler/nr_weights"), &moved).unwrap();
    junction(&fx.game.join("OptiScaler/nr_weights"), &moved);
    let there = snapshot(&moved).unwrap();
    let p = fx.extras(&all(), &[], &["weights"]);
    assert!(p.delete.is_empty() && p.stays.len() == 3, "{:?}", p);
    assert_eq!(snapshot(&moved).unwrap(), there);
    assert_eq!(fx.ids(), ["weights"]);
}

#[test]
fn a_fault_at_any_step_is_put_right_by_recover() {
    let make = || {
        // an original that returns when the weights go, while our file over it was changed
        let mut fx = installed_over(&[("OptiScaler/nr_weights/Real/notes.txt", "the player's notes")]);
        fx.extras(&all(), &["int8-rtx30", "weights"], &[]);
        fx.write("OptiScaler/nr_weights/Real/notes.txt", "changed");
        fx
    };
    let done = {
        let mut fx = make();
        fx.extras(&all(), &["int8-rtx20"], &["int8-rtx30", "weights"]);
        fx.shot().keys().filter(|k| !k.starts_with("OptiScaler-F5 Backup/")).cloned().collect::<Vec<_>>()
    };
    for crash in [false, true] {
        for n in 1.. {
            let mut fx = make();
            let before = fx.shot();
            let (ask, picked) = Fx::ask(&all(), &["int8-rtx20"], &["int8-rtx30", "weights"]);
            let st = fx.stage(&picked);
            faults::arm(n, crash);
            let res = catch_unwind(AssertUnwindSafe(|| fx.run(&st, &ask)));
            faults::disarm();
            if matches!(res, Ok(Ok(None))) {
                assert!(n > 10, "only {} steps", n);
                break;
            }
            let r = change::recover(&fx.manifest, &fx.app, &Logger::null()).unwrap();
            let m = fx.record();
            assert!(!m.unfinished() && m.version == 1, "step {}", n);
            assert!(!snapshot(&fx.game).unwrap().keys().any(|k| k.ends_with(".f5old") || k.ends_with(".f5new")), "step {}", n);
            if r.is_some_and(|r| r.finished) || matches!(res, Ok(Ok(_))) {
                let now: Vec<String> = fx.shot().keys().filter(|k| !k.starts_with("OptiScaler-F5 Backup/")).cloned().collect();
                assert_eq!(now, done, "step {}", n);
                assert_eq!(fx.ids(), ["int8-rtx20"], "step {}", n);
                assert_eq!(fx.read("OptiScaler/nr_weights/Real/notes.txt"), "the player's notes", "step {}", n);
            } else {
                assert_eq!(fx.shot(), before, "step {} crash {}", n, crash);
                assert_eq!(fx.ids(), ["int8-rtx30", "weights"], "step {}", n);
            }
        }
    }
}

#[test]
fn configure_offers_what_is_there_and_suits_the_card_and_writes_only_the_two_lines() {
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx20", "int8-rtx30", "weights"], &[]);
    let offered = |fx: &Fx, card, key: &str| -> Vec<String> {
        let c = settings::configure_for(&fx.game, card);
        let s = c.groups.into_iter().flat_map(|g| g.settings).find(|s| s.key == key).unwrap();
        s.choices.into_iter().map(|c| c.0).collect()
    };
    // FP8's own file is not there, so FP8 is not offered
    assert_eq!(offered(&fx, Some(30), "KernelSet"), ["auto", INT8]);
    assert_eq!(offered(&fx, Some(20), "KernelSet"), ["auto", RTX20]);
    assert_eq!(offered(&fx, None, "KernelSet"), ["auto"]);
    assert_eq!(offered(&fx, Some(30), "WeightsSetB"), ["auto", "Real"]);

    f5setup_core::runtime::stub::set(Some(Some(30)));
    let ask = |key: &str, value: &str| Request::Configure { values: vec![IniSetting { section: "DlssNr".into(), key: key.into(), value: value.into() }], proxy: "dxgi.dll".into() };
    let before = fx.read("OptiScaler.ini");
    for (key, value) in [("KernelSet", FP8), ("KernelSet", RTX20), ("KernelSet", "Made up"), ("KernelSet", "x\r\n[Menu]"), ("WeightsSetB", "Other"), ("WeightsSetB", "..")] {
        assert!(settings::preview(&fx.manifest, &fx.app, None, &ask(key, value)).is_err(), "{key}={value:?}");
    }
    let both = Request::Configure {
        values: vec![
            IniSetting { section: "DlssNr".into(), key: "KernelSet".into(), value: INT8.into() },
            IniSetting { section: "DlssNr".into(), key: "WeightsSetB".into(), value: "Real".into() },
        ],
        proxy: "dxgi.dll".into(),
    };
    let p = settings::preview(&fx.manifest, &fx.app, None, &both).unwrap();
    assert_eq!(p.changes.len(), 2);
    settings::commit(&fx.manifest, &fx.app, None, &both, &p.token, &Logger::null()).unwrap();
    f5setup_core::runtime::stub::set(None);
    let want = before.replace("KernelSet=auto", &format!("KernelSet={INT8}")).replace("WeightsSetB=auto", "WeightsSetB=Real");
    assert_eq!(fs::read(fx.game.join("OptiScaler.ini")).unwrap(), want.as_bytes());
}

#[test]
fn a_ticked_pack_replaces_a_file_kept_before() {
    let mut fx = installed();
    let list = fx.set_file(INT8, "set.txt");
    let diff = "OptiScaler/nr_weights/Real/WEIGHTS_CC_SMALL_FP8.A.diff";
    let gone = "OptiScaler/nr_weights/Real/notes.txt";
    fx.write(&list, "# my list");
    fx.write(diff, "mine");
    let mut m = fx.record();
    m.entries.retain(|e| !matches!(e, Entry::Add { path, .. } if *path == list));
    m.kept = Some(vec![list.clone(), diff.into(), gone.into()]);
    m.save(&fx.manifest).unwrap();

    // Keep is the player's to choose, and a kept list is warned about
    let (ask, picked) = Fx::ask(&all(), &["int8-rtx30"], &[]);
    let st = fx.stage(&picked);
    let keep = HashMap::from([(list.clone(), Choice::Keep)]);
    let p = change::extras_preview(&fx.manifest, &st, &ask, &keep).unwrap();
    assert!(p.warnings.iter().any(|w| w.contains("your own set.txt") && w.contains(INT8)), "{:?}", p.warnings);

    let p = fx.extras(&all(), &["int8-rtx30", "weights"], &[]);
    assert!(p.existing.iter().all(|e| e.choice == Choice::Replace), "{:?}", p.existing);
    assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    assert_ne!(fx.read(&list), "# my list");
    assert_eq!(fx.read(diff), "weights one");
    assert!(p.backup.iter().any(|l| l.path == list));
    assert_eq!(fx.record().kept.unwrap(), Vec::<String>::new());
}

#[test]
fn files_both_need_stay_when_one_comes_as_the_other_goes() {
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx30"], &[]);
    let p = fx.extras(&all(), &["fp8-rtx30"], &["int8-rtx30"]);
    assert!(fx.nvfp4(SHARED) && !fx.nvfp4(ONLY_INT8) && fx.nvfp4(ONLY_FP8), "{:?}", p.delete);
}

#[test]
fn a_set_that_comes_keeps_its_engine_when_another_pack_of_its_folder_goes() {
    let mut fx = installed();
    let mut other = int8();
    other.offer.id = "int8-other".into();
    let both = [int8(), other];
    fx.extras(&both, &["int8-rtx30"], &[]);
    fx.extras(&both, &["int8-other"], &["int8-rtx30"]);
    assert_eq!(fx.read(&fx.set_file(INT8, "nr_engine.dll")), "engine v1");
    assert_eq!(fx.ids(), ["int8-other"]);
}

#[test]
fn engine_dlls_of_two_releases_refuse_a_new_set() {
    let mut fx = installed();
    let engine = fx.set_file(FP8, "nr_engine.dll");
    fx.write(&engine, "another engine");
    let mut m = fx.record();
    for e in &mut m.entries {
        if let Entry::Add { path, sha256, size, .. } = e {
            if *path == engine {
                *sha256 = sha256_bytes(b"another engine");
                *size = 14;
            }
        }
    }
    m.save(&fx.manifest).unwrap();
    let e = fx.preview(&all(), &["int8-rtx20"], &[]).unwrap_err();
    assert_eq!(e.to_string(), "Press Update for this game first, then add extras.");
}

#[test]
fn a_change_of_the_record_alone_is_a_change() {
    let mut fx = installed();
    for f in [SHARED, ONLY_FP8] {
        fx.write(&format!("OptiScaler/nvfp4/{}", f.0), f.1);
    }
    fx.write("OptiScaler/nvfp4/LICENSE.txt", "his licence");
    let mut other = fp8();
    other.offer.id = "fp8-other".into();
    let both = [fp8(), other];
    let a = fx.preview(&both, &["fp8-rtx30"], &[]).unwrap();
    let b = fx.preview(&both, &["fp8-other"], &[]).unwrap();
    assert!(!a.up_to_date && a.add.is_empty() && a.update.is_empty(), "{:?}", a);
    assert_ne!(a.token, b.token);
    fx.extras(&both, &["fp8-rtx30"], &[]);
    assert_eq!(fx.ids(), ["fp8-rtx30"]);
}

#[test]
fn a_releases_set_the_game_uses_stays_ticked() {
    let mut fx = installed();
    fx.extras(&all(), &["fp8-rtx30"], &[]);
    fx.set_ini("KernelSet", FP8);
    let p = fx.preview(&all(), &[], &["fp8-rtx30"]).unwrap();
    assert!(p.up_to_date, "{:?}", p);
    assert_eq!(p.warnings, [format!("\"{FP8}\" stays: the game is set to use it. Choose another kernel set in Configure first.")]);
    assert!(fx.nvfp4(SHARED) && fx.nvfp4(ONLY_FP8));
    assert_eq!(fx.ids(), ["fp8-rtx30"]);
}

#[test]
fn missing_files_are_told_and_put_back() {
    let mut fx = installed();
    fx.extras(&all(), &["int8-rtx30", "fp8-rtx30", "weights"], &[]);
    let lacking = |fx: &Fx| -> Vec<String> {
        let m = fx.record();
        let mut ids: Vec<String> = m.packs.iter().flatten().filter(|p| packs::lacks_files(&m, &fx.game, p)).map(|p| p.id.clone()).collect();
        ids.sort();
        ids
    };
    assert!(lacking(&fx).is_empty());
    let nvfp4 = |f: (&str, &str)| format!("OptiScaler/nvfp4/{}", f.0);
    for gone in [fx.set_file(INT8, "nr_engine.dll"), nvfp4(ONLY_FP8), "OptiScaler/nr_weights/Real/notes.txt".into()] {
        let data = fx.read(&gone);
        fs::remove_file(fx.game.join(&gone)).unwrap();
        let want = if gone.contains("nvfp4") { "fp8-rtx30" } else if gone.contains("weights") { "weights" } else { "int8-rtx30" };
        assert_eq!(lacking(&fx), [want], "{gone}");
        let p = fx.extras(&all(), &[want], &[]);
        assert_eq!(p.missing, std::slice::from_ref(&gone));
        assert_eq!(fx.read(&gone), data);
        assert!(lacking(&fx).is_empty(), "{gone}");
    }
    // a file of the set's own, and one of wilsjo2's that two sets name
    fs::remove_file(fx.game.join(fx.set_file(INT8, "modelB/m.bin"))).unwrap();
    assert_eq!(lacking(&fx), ["int8-rtx30"]);
    fx.extras(&all(), &["int8-rtx30"], &[]);
    fs::remove_file(fx.game.join(nvfp4(SHARED))).unwrap();
    assert_eq!(lacking(&fx), ["fp8-rtx30", "int8-rtx30"]);
}
