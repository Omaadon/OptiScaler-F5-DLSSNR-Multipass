//! Optional packs: the list, which cards a pack suits, downloading it, what it may write, and how it sits beside the
//! release's own files. Nothing here goes online; a small server on this PC stands in for GitHub.
#![cfg(windows)]
use f5setup_core::fetch::{self, Channel};
use f5setup_core::hashing::sha256_bytes;
use f5setup_core::packs::{self, Kind, PackOffer};
use f5setup_core::snapshot::snapshot;
use f5setup_core::*;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

const SET: &str = "INT8 (RTX 30+)";
const PAGE: &str = "https://github.com/janblade/OptiScaler-F5-DLSSNR-Multipass/releases/download/v1/";

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (n, d) in files {
        z.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(d).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn entry(id: &str, kind: &str, name: &str, series: &str, zip: &str, nvfp4: &str) -> String {
    format!(r#"{{"id":"{id}","kind":"{kind}","name":"{name}","about":"A set.","series":{series},"zip":{zip},"unpacked":1000,"nvfp4":{nvfp4}}}"#)
}

fn list(entries: &[String]) -> Vec<u8> {
    format!(r#"{{"format":1,"packs":[{}]}}"#, entries.join(",")).into_bytes()
}

fn asset(name: &str, data: &[u8]) -> String {
    format!(r#"{{"name":"{name}","size":{},"digest":"sha256:{}","browser_download_url":"{PAGE}{name}"}}"#, data.len(), sha256_bytes(data))
}

fn release_json(assets: &[String]) -> Vec<u8> {
    format!(r#"{{"published_at":"2026-12-30T00:00:00Z","assets":[{}]}}"#, assets.join(",")).into_bytes()
}

fn real_list() -> Vec<u8> {
    list(&[
        entry("int8-rtx20", "kernels", "INT8 (RTX 20)", "[20]", r#""Optional-Kernels-INT8-RTX20.zip""#, "[]"),
        entry("int8-rtx30", "kernels", SET, "[30,40,50]", r#""Optional-Kernels-INT8-RTX30.zip""#, "[]"),
        entry("nvfp4", "kernels", "NVFP4 A+B (RTX 50)", "[50]", r#""Optional-Kernels-NVFP4.zip""#, r#"[["int8/x.sm120.cubin",12345,"1A2B3C4D"]]"#),
        entry("weights", "weights", "Model weights", "[]", r#""Optional-Model-Weights.zip""#, "[]"),
        entry("fp8", "builtin", "FP8", "[30,40,50]", "null", "[]"),
        entry("later", "something-new", "../x", "[]", "7", "[]"),
    ])
}

#[test]
fn a_pack_suits_the_cards_it_names_and_no_others() {
    let l = packs::parse(&real_list()).unwrap();
    assert_eq!(l.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["int8-rtx20", "int8-rtx30", "nvfp4", "weights", "fp8"]);
    let free = |card| l.iter().filter(|p| p.kind != Kind::Builtin && packs::blocked(p, card).is_none()).map(|p| p.id.as_str()).collect::<Vec<_>>();
    assert_eq!(free(Some(20)), ["int8-rtx20", "weights"]);
    for card in [30, 40, 50] {
        assert_eq!(free(Some(card)), ["int8-rtx30", "weights"]); // NVFP4 waits for wilsjo2's files
    }
    assert!(free(None).is_empty());
    assert_eq!(packs::blocked(&l[0], Some(50)).unwrap(), "For RTX 20 cards. Yours is RTX 50.");
    assert_eq!(packs::blocked(&l[1], Some(20)).unwrap(), "For RTX 30, 40 and 50 cards. Yours is RTX 20.");
    assert_eq!(packs::blocked(&l[1], None).unwrap(), "Needs a GeForce RTX card. None was found.");
    assert_eq!(packs::blocked(&l[2], Some(50)).unwrap(), "Needs wilsjo2's nvfp4 files (coming next)");
    assert_eq!(packs::blocked(&l[2], Some(30)).unwrap(), "For RTX 50 cards. Yours is RTX 30.");
}

#[test]
fn a_broken_or_hostile_list_gives_no_extras() {
    let ok = |name: &str, zip: &str, id: &str, nvfp4: &str| entry(id, "kernels", name, "[50]", zip, nvfp4);
    let z = r#""Optional-a.zip""#;
    let mut bad: Vec<Vec<u8>> = vec![
        b"".to_vec(),
        b"<html>".to_vec(),
        b"[]".to_vec(),
        br#"{"format":2,"packs":[]}"#.to_vec(),
        br#"{"packs":[]}"#.to_vec(),
        br#"{"format":1,"packs":{}}"#.to_vec(),
        br#"{"format":1,"packs":[{"kind":"kernels"}]}"#.to_vec(),
        vec![b' '; (packs::MAX_LIST + 1) as usize],
    ];
    for name in ["..", "a/b", r"a\\b", "C:x", "CON", "x.", "", r"a\u0001"] {
        bad.push(list(&[ok(name, z, "a", "[]")]));
    }
    for zip in [r#""a.zip""#, r#""Optional-a.exe""#, r#""Optional-../a.zip""#, r#""Optional-a/b.zip""#, "null"] {
        bad.push(list(&[ok("Set", zip, "a", "[]")]));
    }
    for id in ["", "A", "a_b", "../a", "con", "a b"] {
        bad.push(list(&[ok("Set", z, id, "[]")]));
    }
    for nvfp4 in [r#"[["../x",1,"1A2B3C4D"]]"#, r#"[["C:/x",1,"1A2B3C4D"]]"#, r#"[["x",1,"1A2B"]]"#, r#"[["x",1,"1A2B3C4Z"]]"#] {
        bad.push(list(&[ok("Set", z, "a", nvfp4)]));
    }
    bad.push(list(&[ok("Set", z, "a", "[]"), ok("Other", r#""Optional-b.zip""#, "a", "[]")])); // same id
    bad.push(list(&[ok("Set", z, "a", "[]"), ok("Other", r#""OPTIONAL-A.zip""#, "b", "[]")])); // same zip
    bad.push(list(&[ok("Set", z, "a", "[]"), ok("SET", r#""Optional-b.zip""#, "b", "[]")])); // same set folder
    for b in bad {
        assert!(packs::parse(&b).is_err(), "{}", String::from_utf8_lossy(&b));
    }
}

#[test]
fn packs_are_the_releases_list_joined_with_its_zips() {
    let l = real_list();
    let (a, w) = (b"int8 zip".to_vec(), b"weights zip".to_vec());
    let release = asset("v1-Optiscaler-F5.zip", b"release");
    let good = release_json(&[
        release.clone(),
        asset(packs::LIST, &l),
        asset("Optional-Kernels-INT8-RTX30.zip", &a),
        // no digest, and a zip somewhere else: neither is offered
        format!(r#"{{"name":"Optional-Kernels-INT8-RTX20.zip","size":5,"digest":null,"browser_download_url":"{PAGE}x.zip"}}"#),
        format!(r#"{{"name":"Optional-Kernels-NVFP4.zip","size":5,"digest":"sha256:{}","browser_download_url":"https://example.com/x.zip"}}"#, "0".repeat(64)),
        asset("Optional-Model-Weights.zip", &w),
    ]);
    // the optional files are never taken for the release
    assert_eq!(fetch::read_offer(Channel::Latest, &good).unwrap().name, "v1-Optiscaler-F5.zip");
    assert_eq!(fetch::list_asset(&good).unwrap(), (format!("{PAGE}{}", packs::LIST), l.len() as u64, sha256_bytes(&l)));
    let got = fetch::read_packs(&good, &l, Some(50));
    assert_eq!(got.iter().map(|p| (p.id.as_str(), p.size, p.sha256.clone())).collect::<Vec<_>>(), [("int8-rtx30", 8, sha256_bytes(&a)), ("weights", 11, sha256_bytes(&w))]);
    assert!(got.iter().all(|p| p.blocked.is_none() && !p.downloaded));
    // a release with no list, or a list that is not the one GitHub names: no extras, and the release still stands
    let none = release_json(&[release, asset("Optional-Model-Weights.zip", &w)]);
    assert!(fetch::list_asset(&none).is_none());
    assert!(fetch::read_packs(&none, &l, Some(50)).is_empty());
    assert!(fetch::read_offer(Channel::Latest, &none).unwrap().packs.is_empty());
    let mut other = l.clone();
    other[10] ^= 1;
    assert!(fetch::read_packs(&good, &other, Some(50)).is_empty());
    assert!(fetch::read_packs(b"<html>", &l, Some(50)).is_empty());
}

/// Answers every request with the body named by the path.
fn serve(bodies: Vec<(&'static str, Vec<u8>)>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req.split(' ').nth(1).unwrap_or("").to_string();
            let body = bodies.iter().find(|(p, _)| *p == path).map(|b| b.1.clone()).unwrap_or_default();
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
        }
    });
    base
}

fn here(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
}

fn offer(id: &str, kind: Kind, name: &str, data: &[u8], url: String) -> PackOffer {
    PackOffer {
        id: id.into(),
        kind,
        name: name.into(),
        about: String::new(),
        unpacked: 0,
        zip: format!("Optional-{id}.zip"),
        size: data.len() as u64,
        sha256: sha256_bytes(data),
        url,
        blocked: None,
        downloaded: false,
    }
}

#[test]
fn a_pack_is_downloaded_per_channel_and_again_when_it_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let app = AppDirs::new(tmp.path());
    let (one, two) = (vec![1u8; 200_000], vec![2u8; 200_000]);
    let base = serve(vec![("/one", one.clone()), ("/two", two.clone())]);
    let p = |data: &[u8], path: &str| offer("int8", Kind::Kernels, SET, data, format!("{base}{path}"));
    let get = |c, p: &PackOffer| fetch::download_pack_from(&app, c, p, here, &mut |_| true);

    let latest = get(Channel::Latest, &p(&one, "/one")).unwrap();
    let nightly = get(Channel::Nightly, &p(&two, "/two")).unwrap();
    assert_ne!(latest, nightly);
    assert_eq!((fs::read(&latest).unwrap(), fs::read(&nightly).unwrap()), (one.clone(), two.clone()));
    assert!(fetch::have_pack(&app, Channel::Latest, &p(&one, "/one")));
    // there already: not fetched again
    get(Channel::Latest, &p(&one, "/missing")).unwrap();
    // the release has a newer one under the same name (new hash): fetched again, the other channel untouched
    let newer = p(&two, "/two");
    assert_eq!(get(Channel::Latest, &newer).unwrap(), latest);
    assert_eq!(fs::read(&latest).unwrap(), two);
    assert_eq!(fs::read(&nightly).unwrap(), two);
    // a download that is not the listed file changes nothing
    assert!(get(Channel::Latest, &p(&one, "/two")).unwrap_err().to_string().contains("damaged"));
    assert_eq!(fs::read(&latest).unwrap(), two);
    assert_eq!(fs::read_dir(latest.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn a_full_app_data_drive_stops_a_download_before_it_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let app = AppDirs::new(tmp.path());
    let p = offer("w", Kind::Weights, "Model weights", &[3; 5000], "http://127.0.0.1:1/x".into());
    space::stub::set(Some(1 << 20));
    let e = fetch::download_pack_from(&app, Channel::Latest, &p, here, &mut |_| true).unwrap_err().to_string();
    space::stub::set(None);
    assert!(e.contains("Not enough free space on drive ") && e.contains("needed, 1 MB free"), "{}", e);
    assert!(!app.downloads().exists());
    assert!(space::free(tmp.path()).unwrap() > 0, "the real drive answers");
}

// ---------- in a game ----------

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

fn set_path(file: &str) -> String {
    format!("OptiScaler/nr_kernels/{SET}/{file}")
}

/// The release has its own INT8 (RTX 30+) folder with a set list and one file the pack does not have.
fn staged(fx: &Fx, more: &[(&str, &[u8])]) -> StagedPackage {
    let (list, own) = (set_path("set.txt"), set_path("release-only.txt"));
    let mut files: Vec<(&str, &[u8])> = vec![("OptiScaler.dll", b"MZ"), ("OptiScaler.ini", b"[Menu]\r\n"), (&list, b"release list"), (&own, b"release only")];
    files.extend_from_slice(more);
    let zip = fx.root.join("release.zip");
    fs::write(&zip, zip_of(&files)).unwrap();
    let to = fx.root.join("staging");
    let _ = fs::remove_dir_all(&to);
    Package::open(&zip).unwrap().stage(&to, |_| true).unwrap()
}

/// A pack that is in the download folder already.
fn downloaded(fx: &Fx, id: &str, kind: Kind, name: &str, files: &[(&str, &[u8])]) -> PackOffer {
    let z = zip_of(files);
    let p = offer(id, kind, name, &z, String::new());
    let at = fetch::pack_file(&fx.app, Channel::Latest, &p).unwrap();
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    fs::write(at, z).unwrap();
    p
}

fn kernels(fx: &Fx) -> PackOffer {
    let (list, engine, model, readme) = (set_path("set.txt"), set_path("nr_engine.dll"), set_path("modelB/int8_set3.bin"), set_path("README.txt"));
    downloaded(fx, "int8-rtx30", Kind::Kernels, SET, &[(&list, b"pack list"), (&engine, b"engine"), (&model, b"model b"), (&readme, b"read me")])
}

fn weights(fx: &Fx) -> PackOffer {
    downloaded(fx, "weights", Kind::Weights, "Model weights", &[("nr_weights/README.txt", b"w"), ("nr_weights/One/a.diff", b"a"), ("nr_weights/Two/b.diff", b"b")])
}

fn add(fx: &Fx, p: &PackOffer, st: &mut StagedPackage) -> Result<()> {
    packs::add_to_stage(&fx.app, Channel::Latest, p, st)
}

fn plan_of(fx: &Fx, st: &StagedPackage) -> Result<Plan> {
    Plan::build_with(&fx.exe, st, "dxgi.dll", &[], "v", &HashMap::new())
}

fn source_of<'a>(plan: &'a Plan, path: &str) -> Option<&'a str> {
    plan.entries.iter().find_map(|e| match e {
        Entry::Add { path: p, source, .. } if p == path => Some(source.as_str()),
        _ => None,
    })
}

#[test]
fn packs_go_in_over_the_releases_set_list_and_remove_puts_everything_back() {
    let fx = fixture();
    let dir = fx.game.join("OptiScaler/nr_kernels").join(SET);
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(fx.game.join("OptiScaler/nr_weights/One")).unwrap();
    fs::write(dir.join("set.txt"), b"an older list").unwrap();
    fs::write(fx.game.join("OptiScaler/nr_weights/One/a.diff"), b"older weights").unwrap();
    fs::write(fx.game.join("OptiScaler/nr_weights/mine.diff"), b"the player's").unwrap();
    let before = snapshot(&fx.game).unwrap();

    let mut st = staged(&fx, &[]);
    add(&fx, &kernels(&fx), &mut st).unwrap();
    add(&fx, &weights(&fx), &mut st).unwrap();
    let plan = plan_of(&fx, &st).unwrap();
    // the pack's set list, not the release's; the rest of the release's set stays
    assert_eq!(source_of(&plan, &set_path("set.txt")).unwrap(), format!("pack:int8-rtx30/{}", set_path("set.txt")));
    assert_eq!(source_of(&plan, &set_path("release-only.txt")).unwrap(), set_path("release-only.txt"));
    assert_eq!(source_of(&plan, "OptiScaler/nr_weights/Two/b.diff").unwrap(), "pack:weights/nr_weights/Two/b.diff");
    assert_eq!(plan.entries.iter().filter(|e| matches!(e, Entry::Add { path, .. } if path.ends_with("/set.txt"))).count(), 1);
    assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);

    apply(&plan, &st, &fx.app, &Logger::null()).unwrap();
    assert_eq!(fs::read(dir.join("set.txt")).unwrap(), b"pack list");
    assert_eq!(fs::read(dir.join("modelB/int8_set3.bin")).unwrap(), b"model b");
    assert_eq!(fs::read(fx.game.join("OptiScaler/nr_weights/One/a.diff")).unwrap(), b"a");
    // the record says which pack a file came from, and loads again
    let m = Manifest::load(&fx.game.join(MANIFEST_NAME)).unwrap();
    assert!(m.entries.iter().any(|e| matches!(e, Entry::Add { source, .. } if source.starts_with("pack:int8-rtx30/"))));
    let r = remove(&fx.game.join(MANIFEST_NAME), &fx.app, &Logger::null(), &HashMap::new()).unwrap();
    assert!(r.failed.is_empty(), "{:?}", r);
    assert_eq!(snapshot(&fx.game).unwrap(), before);
}

#[test]
fn any_other_double_destination_is_still_an_error() {
    let fx = fixture();
    let mut st = staged(&fx, &[("OptiScaler/nr_weights/One/a.diff", b"release weights")]);
    add(&fx, &weights(&fx), &mut st).unwrap();
    let e = plan_of(&fx, &st).unwrap_err().to_string();
    assert!(e.contains("two files at OptiScaler/nr_weights/One/a.diff"), "{}", e);
}

#[test]
fn a_pack_that_brings_anything_it_may_not_is_refused_whole() {
    let fx = fixture();
    let inside = set_path("set.txt");
    let other_dll = set_path("other.dll");
    let deep_engine = set_path("modelB/nr_engine.dll");
    let exe = set_path("run.exe");
    let kernel_cases = ["dxgi.dll", "OptiScaler.ini", "OptiScaler/plugins/evil.dll", "OptiScaler/nr_kernels/Another/set.txt", "OptiScaler/nr_kernels/README.txt", "nr_weights/a.diff", other_dll.as_str(), deep_engine.as_str(), exe.as_str()];
    for bad in kernel_cases {
        let p = downloaded(&fx, "k", Kind::Kernels, SET, &[(&inside, b"x"), (bad, b"MZ")]);
        let mut st = staged(&fx, &[]);
        let before = st.files.len();
        let e = add(&fx, &p, &mut st).unwrap_err().to_string();
        assert!(e.contains("was refused") && e.contains(bad), "{}: {}", bad, e);
        assert_eq!((st.files.len(), st.packs.len()), (before, 0));
    }
    for bad in ["OptiScaler/nr_weights/a.diff", "dxgi.dll", "nr_weights/x.dll", "nr_weights/nr_engine.dll"] {
        let p = downloaded(&fx, "w", Kind::Weights, "Model weights", &[(bad, b"MZ")]);
        assert!(add(&fx, &p, &mut staged(&fx, &[])).unwrap_err().to_string().contains("was refused"), "{}", bad);
    }
    // a name that climbs out is stopped by the zip checks
    let climbs = format!("OptiScaler/nr_kernels/{SET}/../../../evil.txt");
    let p = downloaded(&fx, "k", Kind::Kernels, SET, &[(&climbs, b"x")]);
    assert!(matches!(add(&fx, &p, &mut staged(&fx, &[])).unwrap_err(), Error::UnsafeEntry { .. }));
    // not the file that was listed, or not there at all
    let p = kernels(&fx);
    let at = fetch::pack_file(&fx.app, Channel::Latest, &p).unwrap();
    let mut data = fs::read(&at).unwrap();
    data[40] ^= 1;
    fs::write(&at, data).unwrap();
    assert!(add(&fx, &p, &mut staged(&fx, &[])).unwrap_err().to_string().contains("damaged"));
    assert!(!at.exists());
    assert!(add(&fx, &p, &mut staged(&fx, &[])).is_err());
    // and one the card cannot use is refused here too, not only greyed out
    let mut p = kernels(&fx);
    p.blocked = Some("For RTX 20 cards.".into());
    assert!(add(&fx, &p, &mut staged(&fx, &[])).unwrap_err().to_string().contains("For RTX 20 cards."));
}

#[test]
fn a_set_the_player_added_to_by_hand_keeps_its_list() {
    let list = set_path("set.txt");
    let choice = |plan: &Plan| plan.existing.iter().find(|e| e.path == list).unwrap().choice;
    let hand = |model_b: bool| {
        let fx = fixture();
        let dir = fx.game.join("OptiScaler/nr_kernels").join(SET);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("set.txt"), b"list with Preset B").unwrap();
        if model_b {
            fs::create_dir_all(dir.join("modelB")).unwrap();
            fs::write(dir.join("modelB/int8_set3.bin"), b"by hand").unwrap();
        }
        fx
    };
    let fx = hand(true);
    let st = staged(&fx, &[]);
    assert_eq!(choice(&plan_of(&fx, &st).unwrap()), Choice::Keep);
    // the player can still choose ours
    let replace = HashMap::from([(list.clone(), Choice::Replace)]);
    assert_eq!(choice(&Plan::build_with(&fx.exe, &st, "dxgi.dll", &[], "v", &replace).unwrap()), Choice::Replace);
    // a pack that brings the set, or a release that brings modelB itself: ours as usual
    let mut with_pack = staged(&fx, &[]);
    add(&fx, &kernels(&fx), &mut with_pack).unwrap();
    assert_eq!(choice(&plan_of(&fx, &with_pack).unwrap()), Choice::Replace);
    let model = set_path("modelB/from-release.bin");
    assert_eq!(choice(&plan_of(&fx, &staged(&fx, &[(&model, b"r")])).unwrap()), Choice::Replace);
    let fx = hand(false);
    assert_eq!(choice(&plan_of(&fx, &staged(&fx, &[])).unwrap()), Choice::Replace);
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

#[test]
fn nothing_is_written_through_a_linked_weights_folder_and_the_player_is_told() {
    let fx = fixture();
    let shared = fx.root.join("shared");
    junction(&fx.game.join("OptiScaler/nr_weights"), &shared);
    let mut st = staged(&fx, &[]);
    add(&fx, &weights(&fx), &mut st).unwrap();
    let plan = plan_of(&fx, &st).unwrap();
    assert_eq!(plan.warnings, ["Model weights is not installed: \"OptiScaler/nr_weights\" in the game folder is a junction or link, and files are never written through it."]);
    assert_eq!(plan.left_out.len(), 3);
    apply(&plan, &st, &fx.app, &Logger::null()).unwrap();
    assert_eq!(snapshot(&shared).unwrap(), BTreeMap::new());
}

#[test]
fn a_full_game_drive_stops_the_install_before_anything_is_touched() {
    let fx = fixture();
    fs::write(fx.game.join("dxgi.dll"), b"another tool").unwrap();
    let before = snapshot(&fx.game).unwrap();
    let mut st = staged(&fx, &[]);
    add(&fx, &kernels(&fx), &mut st).unwrap();
    let plan = plan_of(&fx, &st).unwrap();
    space::stub::set(Some(0));
    let e = apply(&plan, &st, &fx.app, &Logger::null()).unwrap_err().to_string();
    // and a pack is not unpacked onto a full drive either
    let unpack = add(&fx, &weights(&fx), &mut st).unwrap_err().to_string();
    space::stub::set(None);
    assert!(e.contains("Not enough free space on drive ") && e.contains("65 MB needed, 0 MB free"), "{}", e);
    assert!(unpack.contains("Not enough free space"), "{}", unpack);
    assert_eq!(snapshot(&fx.game).unwrap(), before);
}
