use std::{fs, path::*, sync::*, time::*};

use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{
  EventAggregateHandler, EventHandler, FsEventKind as K, FsWatcher, TimeInfoEntry as E, testing::*,
};

#[derive(Clone, Default)]
struct Rec(Arc<Mutex<Vec<String>>>);
impl EventAggregateHandler for Rec {
  fn on_event_handle(&self, ch: FxHashSet<String>, _: FxHashSet<String>) {
    self.0.lock().expect("l").extend(ch);
  }
}
impl EventHandler for Rec {}

fn info(w: &FsWatcher, p: &Path) -> (Option<u64>, bool) {
  let ft = w.collect_time_info_entries().0;
  match ft.into_iter().find(|(n, _)| Path::new(n) == p) {
    Some((_, E::Entry { timestamp, .. })) => (Some(timestamp), false),
    Some((_, E::ExistenceOnlyTimeEntry)) => (None, true),
    _ => (None, false),
  }
}
fn ip(p: impl AsRef<Path>) -> InternedPath {
  InternedPath::from(p.as_ref())
}
async fn u(w: &FsWatcher, r: &Rec, p: [&[&Path]; 6]) {
  let f = |i: usize| p[i].iter().map(ip).collect::<Vec<_>>().into_iter();
  let (b, t) = (|| Box::new(r.clone()), SystemTime::now());
  w.watch((f(0), f(1)), (f(2), f(3)), (f(4), f(5)), t, b(), b())
    .await;
}
async fn wait(mut f: impl FnMut() -> bool) {
  let dl = Instant::now() + Duration::from_secs(5);
  while !f() {
    assert!(Instant::now() < dl, "timeout");
    tokio::time::sleep(Duration::from_millis(15)).await;
  }
}

#[tokio::test]
async fn directory_watcher_routing_and_trailing_slash_preservation() {
  let pairs = if cfg!(unix) {
    "/=/ ///=/ /\\=/\\ /a/b=/a/b /a/b/=/a/b /a/b///=/a/b /a/b\\=/a/b\\"
  } else {
    "/=/ ///=/ /\\=/ \\/=/ ///\\=/ /a/b=/a/b /a/b/=/a/b /a/b///=/a/b C:\\=C:\\ C:\\\\=C:\\ C:/=C:/ C:\\a\\=C:\\a C:/a/=C:/a"
  };
  for (i, e) in pairs.split(' ').map(|s| s.split_once('=').expect("p")) {
    assert_eq!(normalize_dir_path(&ip(i)), ip(e), "{i}");
  }
  let (wm, fk) = (WatcherManager::default(), WatcherSubKind::File);
  let (s, a, a_sl) = (ip("/s"), ip("/s/a"), ip("/s/a/"));
  assert!(wm.watch_file(&ip("/"), fk, 1).is_none() && wm.watch_file(&a, fk, 1) == Some(s.clone()));
  assert!(!wm.get(&s).expect("s").nested_watching && wm.watch_directory(&a_sl, 2) == a);
  assert!(wm.get(&a).expect("dw").nested_watching && wm.logical_directories(&a) == [a_sl.clone()]);
  if a_sl != a {
    wm.watch_directory(&a, 3);
    assert_eq!(wm.logical_directories(&a).len(), 2);
    wm.unwatch_directory(&a);
  }
  wm.unwatch_directory(&a_sl);
  assert!(wm.get(&a).is_none() && wm.directories.len() == 1);
  wm.unwatch_file(&a, fk);
  assert_eq!(wm.directories.len(), 0);

  let (mut dw, now) = (DirectoryWatcher::new(ip("/r")), SystemTime::now());
  let t = now - Duration::from_secs(3600);
  let (m, c, sub, norm, it) = (ip("/r/m"), ip("/r/c"), ip("/r/d/"), ip("/r/d"), ip("/r/i"));
  assert!(dw.set_nested_watching(true) && !dw.set_nested_watching(true));
  assert!(dw.set_file_time(&m, t, true, true) && !dw.context_files.contains(&m));
  assert!(dw.set_file_time(&m, t, false, false) && dw.set_file_time(&c, t, true, false));
  assert!(dw.context_files.insert(c.clone()) && !dw.set_file_time(&c, t, false, false));
  assert!(dw.set_directory(&sub, t, true) && !dw.set_directory(&ip("/r"), t, true));
  assert!(dw.set_missing(&c, false) && dw.removed_times.contains_key(&c) && !dw_file(&dw, &c));
  assert!(dw.set_file_time(&it, t, true, false) && dw.context_files.insert(it.clone()));
  assert!(dw.set_directory(&it, now, false) && !dw_file(&dw, &it) && dw.set_missing(&it, false));
  assert!(!dw.context_files.contains(&it) && !dw.directories.contains(&it));
  assert!(dw.set_file_time(&c, now, false, false) && !dw.removed_times.contains_key(&c));
  assert!(dw.directories.contains(&norm) && dw.directory_safe_times.contains_key(&norm));
  assert!(dw.on_directory_removed().0 == [norm] && !dw.exists_on_disk);
  dw.removed_times.insert(ip("/r/old"), 0);
  (0..1025).for_each(|i| {
    let p = ip(format!("/r/f{i}"));
    assert!(dw.set_file_time(&p, now, false, false) && dw.set_missing(&p, false));
    assert!(i != 1023 || dw.removed_times.len() == 1024);
  });
  assert!(dw.removed_times.len() == 1 && !dw.removed_times.contains_key(&ip("/r/old")));

  let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
  let sl = |p: &Path| PathBuf::from(format!("{}/", p.display()));
  let wf = |p: &Path, m| fs::File::create(p).expect("w").set_modified(m).expect("m");
  let tmp = tempfile::tempdir().expect("tmp");
  let root = tmp.path().canonicalize().expect("canon");
  let w = FsWatcher::new(Default::default(), Default::default());
  let r = Rec::default();
  let [a1, m1, a2, m2] = ["a1", "a1/m", "a2", "a2/m"].map(|s| root.join(s));
  let [dp, d2, out, gd] = ["p", "p/c", "out", "out/gen"].map(|s| root.join(s));
  let [man, miss, sen, it, sub] = ["m", "x", "s", "i", "sub"].map(|s| out.join(s));
  let _ = [&a1, &a2, &d2, &out].map(|d| fs::create_dir_all(d).expect("dir"));
  let _ = [&m1, &m2, &man, &miss, &sen, &it, &sub].map(|p| wf(p, old));
  let (a2s, d2s) = (sl(&a2), sl(&d2));
  u(&w, &r, [&[], &[], &[&a1, &a2s], &[], &[], &[]]).await;
  let dt = w.collect_time_info_entries().1;
  let ok = dt
    .iter()
    .any(|(n, e)| Path::new(n) == a2s && !matches!(e, E::Null));
  assert!(ok && info(&w, &m1).0.is_some() && info(&w, &m2).0.is_some());
  let _ = [&m1, &m2].map(|p| fs::remove_file(p).expect("rm"));
  wait(|| info(&w, &m1).0.is_none() && info(&w, &m2).0.is_none()).await;
  assert!(watcher_dw_files_empty(&w, &ip(&a1)) && watcher_dw_files_empty(&w, &ip(&a2)));
  let has = |p: &Path| r.0.lock().expect("l").iter().any(|x| Path::new(x) == p);
  u(&w, &r, [&[], &[], &[&dp, &d2s], &[&a1, &a2s], &[], &[]]).await;
  tokio::time::sleep(Duration::from_millis(120)).await;
  assert_eq!(watcher_counts(&w).0, 2);
  r.0.lock().expect("l").clear();
  fs::remove_dir(&d2).expect("rm");
  let ev = |p: &Path, k| w.trigger_event(&ip(p), k);
  ev(&d2, K::Remove);
  wait(|| has(&dp)).await;
  tokio::time::sleep(Duration::from_millis(80)).await;
  assert!(!has(&d2s));
  let (fa, b, c): (&[&Path], &[&Path], &[&Path]) = (&[&man, &sen], &[&dp, &d2s], &[&miss, &gd]);
  u(&w, &r, [fa, &[], &[&out], b, c, &[]]).await;
  assert!(info(&w, &miss).0.is_some() && !info(&w, &gd).1);
  fs::create_dir(&gd).expect("mkdir");
  ev(&gd, K::Change);
  wait(|| info(&w, &gd).1).await;
  u(&w, &r, [&[], &[], &[], &[&out], &[], &[]]).await;
  assert!(info(&w, &miss).0.is_some() && info(&w, &gd).1);
  wf(&sen, old + Duration::from_secs(60));
  let _ = [&man, &sen].map(|p| ev(p, K::Change));
  wait(|| has(&sen)).await;
  assert!(!has(&man));
  u(&w, &r, [&[], fa, &[&out], &[], &[&it], c]).await;
  let _ = [&it, &sub].map(|p| fs::remove_file(p).and_then(|_| fs::create_dir(p)));
  let _ = [&it, &sub].map(|p| ev(p, K::Change));
  wait(|| info(&w, &it).1 && info(&w, &sub).1).await;
  u(&w, &r, [&[], &[], &[&sub], &[&out], &[], &[]]).await;
  assert!(info(&w, &it).0.is_none());
  u(&w, &r, [&[], &[], &[], &[&sub], &[], &[&it]]).await;
  assert_eq!(watcher_counts(&w), (0, (0, 0)));
  #[cfg(unix)]
  {
    let (a1s, st, ic) = (sl(&a1), root.join("stage"), a1.join("icons"));
    let isl = sl(&ic);
    wf(&st, old);
    u(&w, &r, [&[], &[], &[&a1, &a1s, &isl], &[], &[], &[]]).await;
    fs::rename(&st, &ic).expect("rename");
    wait(|| info(&w, &ic).0.is_some()).await;
    u(&w, &r, [&[&ic], &[], &[], &[&a1, &isl], &[], &[]]).await;
    u(&w, &r, [&[], &[&ic], &[], &[&a1s], &[], &[]]).await;
    assert_eq!(watcher_counts(&w).0, 0);
    let [ou, tg, lk] = ["outer", "target", "outer/link"].map(|s| root.join(s));
    let _ = [&ou, &tg].map(|d| fs::create_dir(d).expect("d"));
    let bs = tg.join("theme\\");
    let _ = [&tg.join("tf.js"), &bs].map(|p| wf(p, old));
    std::os::unix::fs::symlink(&tg, &lk).expect("sym");
    u(&w, &r, [&[], &[], &[&ou, &sl(&lk), &tg], &[], &[], &[]]).await;
    assert!(info(&w, &bs).0.is_some() && info(&w, &tg.join("theme")).0.is_none());
    u(&w, &r, [&[], &[], &[], &[&ou, &tg], &[], &[]]).await;
    assert!(info(&w, &lk).0.is_some() && watcher_counts(&w).0 == 2);
    u(&w, &r, [&[], &[], &[], &[&sl(&lk)], &[], &[]]).await;
    assert_eq!(watcher_counts(&w), (0, (0, 0)));
  }
  w.close().await.expect("close");
}
