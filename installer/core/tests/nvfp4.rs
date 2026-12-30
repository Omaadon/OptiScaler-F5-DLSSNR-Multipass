//! wilsjo2's nvfp4 files: which are needed, taking them from either zip, and the download that goes on where it
//! stopped. Small made-up zips stand in for the real ones; a server on this PC stands in for GitHub.
#![cfg(windows)]
use f5setup_core::fetch::{self, Channel};
use f5setup_core::hashing::sha256_bytes;
use f5setup_core::nvfp4::{self, Source, Zip};
use f5setup_core::packs::{self, Kind, PackOffer};
use f5setup_core::snapshot::snapshot;
use f5setup_core::*;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const A: &[u8] = b"kernel a";
const B: &[u8] = b"kernel bb, a bit longer";

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (n, d) in files {
        z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(d).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn need(path: &str, data: &[u8]) -> nvfp4::Need {
    (path.into(), data.len() as u64, format!("{:08X}", crc32fast::hash(data)))
}

fn set(id: &str, files: &[nvfp4::Need]) -> PackOffer {
    PackOffer {
        id: id.into(),
        kind: Kind::Builtin,
        name: id.to_uppercase(),
        about: String::new(),
        unpacked: 0,
        zip: String::new(),
        size: 0,
        sha256: String::new(),
        url: String::new(),
        nvfp4: files.to_vec(),
        blocked: None,
        downloaded: false,
    }
}

/// Two sets that share a file.
fn sets() -> [PackOffer; 2] {
    [set("one", &[need("int8/a.cubin", A), need("b.cubin", B)]), set("two", &[need("INT8/a.cubin", A)])]
}

struct Fx {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    game: PathBuf,
    exe: PathBuf,
    app: AppDirs,
}

fn fixture() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let game = root.join("game");
    fs::create_dir_all(&game).unwrap();
    let exe = game.join("Game.exe");
    fs::write(&exe, b"exe").unwrap();
    Fx { app: AppDirs::new(root.join("app")), _tmp: tmp, root, game, exe }
}

impl Fx {
    fn file(&self, name: &str) -> PathBuf {
        self.game.join("OptiScaler/nvfp4").join(name)
    }
    fn put(&self, name: &str, data: &[u8]) {
        fs::create_dir_all(self.file(name).parent().unwrap()).unwrap();
        fs::write(self.file(name), data).unwrap();
    }
    fn staged(&self) -> StagedPackage {
        let zip = self.root.join("release.zip");
        fs::write(&zip, zip_of(&[("OptiScaler.dll", b"MZ"), ("OptiScaler.ini", b"[Menu]\r\n")])).unwrap();
        let to = self.root.join("staging");
        let _ = fs::remove_dir_all(&to);
        Package::open(&zip).unwrap().stage(&to, |_| true).unwrap()
    }
    fn plan(&self, st: &StagedPackage, choices: &[(&str, Choice)]) -> Plan {
        let choices = choices.iter().map(|(p, c)| (p.to_string(), *c)).collect();
        Plan::build_with(&self.exe, st, "dxgi.dll", &[], "v", &choices).unwrap()
    }
    /// Stage the sets' files, install, and give back what is now in the game's nvfp4 folder.
    fn install(&self, src: &Source, picked: &[PackOffer]) -> Plan {
        let mut st = self.staged();
        nvfp4::add_to_stage(&self.app, src, picked, Some(&self.game), &mut st).unwrap();
        let plan = self.plan(&st, &[]);
        apply(&plan, &st, &self.app, &Logger::null()).unwrap();
        plan
    }
    fn remove(&self) {
        remove(&self.game.join(MANIFEST_NAME), &self.app, &Logger::null(), &HashMap::new()).unwrap();
    }
}

/// Our copy: `/` names, with his licence and our note.
fn ours_zip() -> Vec<u8> {
    zip_of(&[
        ("OptiScaler/nvfp4/int8/a.cubin", A),
        ("OptiScaler/nvfp4/b.cubin", B),
        ("OptiScaler/nvfp4/unneeded.cubin", b"nobody asked"),
        ("OptiScaler/nvfp4/LICENSE.txt", b"the zip's licence"),
    ])
}

/// wilsjo2's own: a whole OptiScaler, `\` names.
fn his_zip() -> Vec<u8> {
    let z = zip_of(&[
        ("OptiScaler.dll", b"his program"),
        ("OptiScaler\\OptiScaler.dll", b"his program"),
        ("OptiScaler\\nvfp4\\int8\\a.cubin", A),
        ("OptiScaler\\nvfp4\\b.cubin", B),
    ]);
    assert!(z.windows(29).any(|w| w == b"OptiScaler\\nvfp4\\int8\\a.cubin"), "the zip really has backslashes");
    z
}

fn source(ours: &[u8], his: &[u8], url: String) -> Source {
    let z = |name: &str, data: &[u8]| Zip { zip: name.into(), size: data.len() as u64, sha256: sha256_bytes(data) };
    Source { url, ours: z("ours.zip", ours), original: z("his.zip", his) }
}

/// The player's download folder holds our copy already.
fn cached(fx: &Fx) -> Source {
    let src = source(&ours_zip(), &his_zip(), String::new());
    let dir = fx.app.downloads().join("nvfp4");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("ours.zip"), ours_zip()).unwrap();
    src
}

fn files_below(dir: &Path) -> Vec<String> {
    snapshot(dir).unwrap().keys().map(|k| k.to_string()).filter(|k| dir.join(k).is_file()).collect()
}

#[test]
fn the_built_in_addresses_are_usable() {
    let s = nvfp4::source();
    assert!(fetch::github(&s.url) && s.url.ends_with(&s.ours.zip));
    for z in [&s.ours, &s.original] {
        assert!(z.sha256.len() == 64 && z.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert!(z.size > 1 << 29 && z.size < 2 << 30, "{}", z.zip);
    }
}

#[test]
fn a_file_two_sets_need_counts_once_and_one_that_is_right_is_not_asked_for() {
    let fx = fixture();
    let names = |v: Vec<nvfp4::Need>| v.into_iter().map(|f| f.0).collect::<Vec<_>>();
    assert_eq!(names(nvfp4::needed(&sets())), ["int8/a.cubin", "b.cubin"]);
    assert_eq!(names(nvfp4::missing(Some(&fx.game), &sets())), ["int8/a.cubin", "b.cubin", "LICENSE.txt", "README-backup.txt"]);
    let src = cached(&fx);
    let st = nvfp4::state(&fx.app, &src, &sets(), Some(&fx.game)).unwrap();
    assert!(st.have && st.zip == src.ours.size && st.game > (A.len() + B.len()) as u64);
    // the right content is left alone; the same size with other content is not
    fx.put("int8/a.cubin", A);
    fx.put("b.cubin", &vec![b'x'; B.len()]);
    assert_eq!(names(nvfp4::missing(Some(&fx.game), &sets())), ["b.cubin", "LICENSE.txt", "README-backup.txt"]);
    std::thread::sleep(std::time::Duration::from_millis(50)); // so that the write time moves
    fx.put("b.cubin", B);
    assert!(nvfp4::missing(Some(&fx.game), &sets()).is_empty());
    assert_eq!(nvfp4::state(&fx.app, &src, &sets(), Some(&fx.game)).unwrap().game, 0);
    assert_eq!(nvfp4::state(&fx.app, &src, &[set("x", &[])], Some(&fx.game)), None);
    // nothing missing: no zip is needed at all
    fs::remove_dir_all(fx.app.downloads()).unwrap();
    let mut st = fx.staged();
    nvfp4::add_to_stage(&fx.app, &src, &sets(), Some(&fx.game), &mut st).unwrap();
    assert!(st.files.iter().all(|f| !f.zip_path.contains("nvfp4")));
}

#[test]
fn the_page_remembers_a_file_by_size_and_time_but_preparing_reads_it() {
    let fx = fixture();
    let src = cached(&fx);
    let pick = [set("one", &[need("b.cubin", B)])];
    let texts = [("LICENSE.txt", include_bytes!("../../rules/nvfp4-LICENSE.txt").as_slice()), ("README-backup.txt", include_bytes!("../../rules/nvfp4-README.txt").as_slice())];
    for (name, data) in texts {
        fx.put(name, data);
    }
    fx.put("b.cubin", B);
    let page = || nvfp4::state(&fx.app, &src, &pick, Some(&fx.game)).unwrap().game;
    assert_eq!(page(), 0);
    let written = fs::metadata(fx.file("b.cubin")).unwrap().modified().unwrap();
    let change = |to: std::time::SystemTime| {
        fx.put("b.cubin", &vec![b'x'; B.len()]);
        fs::OpenOptions::new().write(true).open(fx.file("b.cubin")).unwrap().set_modified(to).unwrap();
    };
    change(written);
    assert_eq!(page(), 0, "not read again");
    // without the zip, preparing says what to do, and the page then offers it
    fs::remove_dir_all(fx.app.downloads()).unwrap();
    let e = nvfp4::add_to_stage(&fx.app, &src, &pick, Some(&fx.game), &mut fx.staged()).unwrap_err().to_string();
    assert!(e.contains("not downloaded") && e.ends_with("Untick ONE to go on without it."), "{}", e);
    assert_eq!(page(), B.len() as u64);
    assert!(!nvfp4::state(&fx.app, &src, &pick, Some(&fx.game)).unwrap().have);
    // a new write time is enough for the page to look again
    fx.put("b.cubin", B);
    change(written + std::time::Duration::from_secs(5));
    assert_eq!(page(), B.len() as u64);
}

#[test]
fn only_the_needed_files_go_in_from_our_copy_and_remove_takes_them() {
    let fx = fixture();
    let src = cached(&fx);
    let before = snapshot(&fx.game).unwrap();
    let plan = fx.install(&src, &sets());
    assert_eq!(files_below(&fx.game.join("OptiScaler/nvfp4")), ["LICENSE.txt", "README-backup.txt", "b.cubin", "int8/a.cubin"]);
    assert_eq!((fs::read(fx.file("int8/a.cubin")).unwrap(), fs::read(fx.file("b.cubin")).unwrap()), (A.to_vec(), B.to_vec()));
    // the licence is the one the setup carries, whatever the zip has
    assert_eq!(fs::read(fx.file("LICENSE.txt")).unwrap(), include_bytes!("../../rules/nvfp4-LICENSE.txt"));
    assert!(plan.entries.iter().any(|e| matches!(e, Entry::Add { source, .. } if source == "nvfp4:OptiScaler/nvfp4/b.cubin")));
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), before);
}

#[test]
fn his_own_zip_with_backslashes_works_and_nothing_else_of_it_is_unpacked() {
    let fx = fixture();
    let src = source(&ours_zip(), &his_zip(), String::new());
    let pick = fx.root.join("downloaded by hand.zip");
    fs::write(&pick, b"something else").unwrap();
    assert!(nvfp4::import(&fx.app, &src, &pick).unwrap_err().to_string().contains("This is not ours.zip"));
    fs::write(&pick, vec![0u8; src.original.size as usize]).unwrap();
    assert!(nvfp4::import(&fx.app, &src, &pick).is_err());
    assert!(!fx.app.downloads().join("nvfp4").exists());
    fs::write(&pick, his_zip()).unwrap();
    let dir = fx.app.downloads().join("nvfp4");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("import-1.part"), b"half").unwrap();
    nvfp4::import(&fx.app, &src, &pick).unwrap();
    assert!(!dir.join("import-1.part").exists());
    nvfp4::import(&fx.app, &src, &pick).unwrap(); // a second time is fine
    fs::remove_file(&pick).unwrap(); // the setup kept its own copy
    let mut st = fx.staged();
    nvfp4::add_to_stage(&fx.app, &src, &sets(), Some(&fx.game), &mut st).unwrap();
    assert_eq!(files_below(&st.root.join("nvfp4-unpacked")), ["OptiScaler/nvfp4/LICENSE.txt", "OptiScaler/nvfp4/README-backup.txt", "OptiScaler/nvfp4/b.cubin", "OptiScaler/nvfp4/int8/a.cubin"]);
    let plan = fx.plan(&st, &[]);
    apply(&plan, &st, &fx.app, &Logger::null()).unwrap();
    assert_eq!(fs::read(fx.game.join("dxgi.dll")).unwrap(), b"MZ");
    assert!(!fx.game.join("OptiScaler/OptiScaler.dll").exists());
}

#[test]
fn a_file_the_game_has_stays_and_survives_remove() {
    let fx = fixture();
    let src = cached(&fx);
    fx.put("int8/a.cubin", A);
    fx.put("b.cubin", b"an older version");
    let before = snapshot(&fx.game).unwrap();
    let plan = fx.install(&src, &sets());
    let touched: Vec<&str> = plan.entries.iter().filter_map(|e| match e { Entry::Add { path, .. } | Entry::Backup { path, .. } => Some(path.as_str()), _ => None }).collect();
    assert!(!touched.contains(&"OptiScaler/nvfp4/int8/a.cubin"), "not recorded as ours");
    assert_eq!(plan.existing.iter().map(|e| (e.path.as_str(), e.choice)).collect::<Vec<_>>(), [("OptiScaler/nvfp4/b.cubin", Choice::Replace)]);
    assert_eq!(fs::read(fx.file("b.cubin")).unwrap(), B);
    fx.remove();
    assert_eq!(snapshot(&fx.game).unwrap(), before);

    // the player keeps theirs, and is told what that may mean
    let mut st = fx.staged();
    nvfp4::add_to_stage(&fx.app, &src, &sets(), Some(&fx.game), &mut st).unwrap();
    fx.put("LICENSE.txt", b"their own note");
    let plan = fx.plan(&st, &[("OptiScaler/nvfp4/b.cubin", Choice::Keep), ("OptiScaler/nvfp4/LICENSE.txt", Choice::Keep)]);
    assert!(plan.warnings.iter().any(|w| w.starts_with("You keep other versions of 1 of wilsjo2's nvfp4 files")), "{:?}", plan.warnings);
}

#[test]
fn a_zip_that_is_damaged_or_holds_the_wrong_file_is_refused() {
    let fx = fixture();
    let mut src = cached(&fx);
    let stage = |src: &Source, picked: &[PackOffer]| nvfp4::add_to_stage(&fx.app, src, picked, Some(&fx.game), &mut fx.staged()).unwrap_err().to_string();
    let other = [set("one", &[need("int8/a.cubin", b"kernel A")])]; // same size, other content
    let e = stage(&src, &other);
    assert!(e.contains("is not the file the set needs") && e.ends_with("Untick ONE to go on without it."), "{}", e);
    assert!(stage(&src, &[set("one", &[need("gone.cubin", A)])]).contains("does not hold gone.cubin"));
    let zip = fx.app.downloads().join("nvfp4/ours.zip");
    src.ours.sha256 = "0".repeat(64);
    assert!(stage(&src, &sets()).contains("damaged"));
    assert!(!zip.exists());
    assert!(stage(&src, &sets()).contains("not downloaded"));
}

#[test]
fn a_linked_nvfp4_folder_greys_the_sets_that_would_write_into_it() {
    let fx = fixture();
    let shared = fx.root.join("shared");
    fs::create_dir_all(shared.join("int8")).unwrap();
    fs::create_dir_all(fx.game.join("OptiScaler")).unwrap();
    let st = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(fx.game.join("OptiScaler").join("nvfp4"))
        .arg(&shared)
        .output()
        .unwrap();
    assert!(st.status.success());
    let [one, _] = sets();
    assert!(packs::why_not(&one, Some(&fx.game)).unwrap().contains("\"OptiScaler/nvfp4\""));
    // a shared folder that has them all is no problem
    for (name, data) in [("int8/a.cubin", A), ("b.cubin", B), ("LICENSE.txt", include_bytes!("../../rules/nvfp4-LICENSE.txt").as_slice()), ("README-backup.txt", include_bytes!("../../rules/nvfp4-README.txt").as_slice())] {
        fs::write(shared.join(name), data).unwrap();
    }
    assert_eq!(packs::why_not(&one, Some(&fx.game)), None);
    // one goes missing after the page was drawn: nothing is written through the link, and the player is told
    fs::remove_file(shared.join("b.cubin")).unwrap();
    let src = cached(&fx);
    let was = snapshot(&shared).unwrap();
    let plan = fx.install(&src, &[one]);
    assert!(plan.warnings.iter().any(|w| w.starts_with("Not installed: wilsjo2's nvfp4 files.")), "{:?}", plan.warnings);
    assert_eq!(snapshot(&shared).unwrap(), was);
}

fn release(assets: &[(&str, &[u8])]) -> Vec<u8> {
    let assets: Vec<String> = assets
        .iter()
        .map(|(name, data)| {
            format!(
                r#"{{"name":"{name}","size":{},"digest":"sha256:{}","browser_download_url":"https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases/download/v1/{name}"}}"#,
                data.len(),
                sha256_bytes(data)
            )
        })
        .collect();
    format!(r#"{{"assets":[{}]}}"#, assets.join(",")).into_bytes()
}

fn builtin(id: &str, series: &str, nvfp4: &str) -> String {
    format!(r#"{{"id":"{id}","kind":"builtin","name":"{id}","about":"","series":{series},"zip":null,"unpacked":0,"nvfp4":{nvfp4}}}"#)
}

fn list(entries: &[String]) -> Vec<u8> {
    format!(r#"{{"format":1,"packs":[{}]}}"#, entries.join(",")).into_bytes()
}

#[test]
fn the_releases_own_sets_are_offered_for_their_cards_and_need_no_zip_of_their_own() {
    let l = list(&[
        builtin("fp8", "[30,40,50]", r#"[["fp8\\x.cubin",1,"00000000"]]"#),
        builtin("nvfp4", "[50]", r#"[["y.cubin",1,"00000000"]]"#),
        builtin("plain", "[]", "[]"),
    ]);
    let json = release(&[("Optional-Packs.json", &l)]);
    for card in [30, 40, 50] {
        let offered = fetch::read_packs(&json, &l, Some(card));
        assert_eq!(offered.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["fp8", "nvfp4"]);
        assert_eq!(offered.iter().map(|p| p.blocked.is_none()).collect::<Vec<_>>(), [true, card == 50], "RTX {}", card);
        assert_eq!(offered[0].nvfp4[0].0, "fp8/x.cubin");
    }
    let fx = fixture();
    let p = &fetch::read_packs(&json, &l, Some(50))[0];
    assert!(fetch::have_pack(&fx.app, Channel::Latest, p));
    fetch::download_pack_from(&fx.app, Channel::Latest, p, here, &mut |_| true).unwrap();
    let mut st = fx.staged();
    let files = st.files.len();
    packs::add_to_stage(&fx.app, Channel::Latest, p, &mut st).unwrap();
    assert_eq!(st.files.len(), files);
}

#[test]
fn a_list_that_names_a_program_or_one_file_two_ways_is_refused() {
    let ok = builtin("a", "[]", r#"[["x.cubin",1,"0000000a"]]"#);
    assert!(packs::parse(&list(&[ok.clone(), builtin("b", "[]", r#"[["X.cubin",1,"0000000A"]]"#)])).is_ok());
    for bad in [
        r#"[["x.cubin",2,"0000000A"]]"#,
        r#"[["X.CUBIN",1,"0000000B"]]"#,
        r#"[["nvapi64.dll",1,"0000000A"]]"#,
        r#"[["..\\x.cubin",1,"0000000A"]]"#,
    ] {
        assert!(packs::parse(&list(&[ok.clone(), builtin("b", "[]", bad)])).is_err(), "{}", bad);
    }
}

// ---------- the download that goes on ----------

#[derive(Clone, Copy)]
enum Reply {
    /// The whole file, whatever was asked.
    Whole,
    /// The head for what was asked, this many bytes of it, then the line goes dead.
    Cut(usize),
    /// Like Cut, but the line stays open without a word.
    Stall(usize),
    /// What was asked for.
    Ranged,
    /// The same, from a file that changed meanwhile.
    Changed,
    Redirect,
    /// A redirect to this port under a name that is not allowed.
    Away(u16),
    Gone,
}

/// Answers each request with the next reply; remembers the `Range:` of each.
fn serve(data: Vec<u8>, replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<Option<u64>>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (seen, here) = (asked.clone(), base.clone());
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            let from: Option<u64> = req.split("range: bytes=").nth(1).and_then(|r| r.split('-').next()).and_then(|r| r.parse().ok());
            seen.lock().unwrap().push(from);
            let reply = replies.next().unwrap_or(Reply::Gone);
            let start = if matches!(reply, Reply::Whole) { 0 } else { from.unwrap_or(0) as usize };
            let head = |len: usize| match start {
                0 => format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"),
                _ => format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n", data.len() - 1, data.len()),
            };
            let rest = &data[start.min(data.len())..];
            let _ = match reply {
                Reply::Whole | Reply::Ranged => s.write_all(head(rest.len()).as_bytes()).and_then(|_| s.write_all(rest)),
                Reply::Changed => s.write_all(head(rest.len()).as_bytes()).and_then(|_| s.write_all(&vec![0; rest.len()])),
                Reply::Cut(n) => s.write_all(head(rest.len()).as_bytes()).and_then(|_| s.write_all(&rest[..n])),
                Reply::Stall(n) => {
                    let r = s.write_all(head(rest.len()).as_bytes()).and_then(|_| s.write_all(&rest[..n]));
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(20));
                        drop(s);
                    });
                    r
                }
                Reply::Redirect => s.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {here}/elsewhere\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmoved").as_bytes()),
                Reply::Away(port) => s.write_all(format!("HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()),
                Reply::Gone => s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"),
            };
        }
    });
    (base, asked)
}

fn here(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
}

struct Down {
    fx: Fx,
    src: Source,
    asked: Arc<Mutex<Vec<Option<u64>>>>,
    data: Vec<u8>,
}

fn down(replies: &[Reply]) -> Down {
    let data: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
    let (base, asked) = serve(data.clone(), replies.to_vec());
    Down { fx: fixture(), src: source(&data, b"his", base + "/file"), asked, data }
}

impl Down {
    fn get(&self) -> Result<()> {
        nvfp4::download(&self.fx.app, &self.src, here, &mut |_| true)
    }
    fn dir(&self) -> PathBuf {
        self.fx.app.downloads().join("nvfp4")
    }
    fn part(&self) -> PathBuf {
        self.dir().join(format!("{}.part", self.src.ours.sha256))
    }
    /// The finished file is right and nothing else is left.
    fn done(&self) {
        assert_eq!(fs::read(self.dir().join("ours.zip")).unwrap(), self.data);
        assert_eq!(fs::read_dir(self.dir()).unwrap().count(), 1);
    }
}

#[test]
fn a_cut_connection_goes_on_where_it_stopped() {
    let d = down(&[Reply::Cut(150_000), Reply::Cut(100_000), Reply::Redirect, Reply::Ranged]);
    let e = d.get().unwrap_err().to_string();
    assert!(e.contains("goes on where it stopped"), "{}", e);
    assert_eq!(fs::read(d.part()).unwrap(), d.data[..150_000]);
    assert!(d.get().is_err());
    assert_eq!(fs::metadata(d.part()).unwrap().len(), 250_000);
    d.get().unwrap(); // by way of a redirect
    d.done();
    assert_eq!(*d.asked.lock().unwrap(), [None, Some(150_000), Some(250_000), Some(250_000)]);
}

#[test]
fn a_changed_file_fails_the_hash_and_starts_over() {
    let d = down(&[Reply::Cut(150_000), Reply::Changed, Reply::Ranged]);
    assert!(d.get().is_err());
    let e = d.get().unwrap_err().to_string();
    assert!(e.contains("damaged") && e.contains("deleted"), "{}", e);
    assert!(!d.part().exists() && !d.dir().join("ours.zip").exists());
    d.get().unwrap();
    d.done();
    assert_eq!(d.asked.lock().unwrap().last(), Some(&None));
}

#[test]
fn a_server_that_ignores_the_range_gives_the_whole_file_again() {
    let d = down(&[Reply::Cut(150_000), Reply::Whole, Reply::Whole]);
    assert!(d.get().is_err());
    d.get().unwrap();
    d.done();
}

#[test]
fn an_error_answer_leaves_the_part_as_it_was() {
    let d = down(&[Reply::Cut(150_000), Reply::Gone, Reply::Ranged]);
    assert!(d.get().is_err());
    let e = d.get().unwrap_err().to_string();
    assert!(e.contains("not on GitHub"), "{}", e);
    assert_eq!(fs::read(d.part()).unwrap(), d.data[..150_000]);
    d.get().unwrap();
    d.done();
    // an error answer to a first try leaves nothing behind
    let d = down(&[Reply::Gone]);
    assert!(d.get().is_err());
    assert!(!d.part().exists());
}

#[test]
fn a_resumed_request_sent_to_another_host_is_refused() {
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    other.set_nonblocking(true).unwrap();
    let d = down(&[Reply::Cut(150_000), Reply::Away(other.local_addr().unwrap().port()), Reply::Ranged]);
    assert!(d.get().is_err());
    let e = d.get().unwrap_err().to_string();
    assert!(e.contains("not GitHub's") && e.contains("goes on where it stopped"), "{}", e);
    assert_eq!(other.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(fs::read(d.part()).unwrap(), d.data[..150_000]);
    d.get().unwrap();
    d.done();
}

#[test]
fn cancel_keeps_the_part() {
    let d = down(&[Reply::Stall(150_000), Reply::Ranged]);
    let e = nvfp4::download(&d.fx.app, &d.src, here, &mut |n| n < 100_000).unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{:?}", e);
    // what curl had written so far: its last buffer may not be on disk
    let part = fs::read(d.part()).unwrap();
    assert!(part.len() >= 100_000 && part == d.data[..part.len()], "{}", part.len());
    d.get().unwrap();
    d.done();
    assert_eq!(d.asked.lock().unwrap()[1], Some(part.len() as u64));
}

#[test]
fn two_setups_never_write_the_same_part() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = down(&[Reply::Ranged]);
    fs::create_dir_all(d.dir()).unwrap();
    let held = |p: PathBuf| fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(p).unwrap();
    let lock = held(d.dir().join(format!("{}.lock", d.src.ours.sha256)));
    assert!(d.get().unwrap_err().to_string().contains("downloaded already"));
    drop(lock);
    // an orphaned download tool still has the part open
    fs::write(d.part(), &d.data[..10]).unwrap();
    let writer = fs::OpenOptions::new().append(true).open(d.part()).unwrap();
    assert!(d.get().unwrap_err().to_string().contains("downloaded already"));
    drop(writer);
    assert!(d.asked.lock().unwrap().is_empty());
    d.get().unwrap();
    d.done();
}
