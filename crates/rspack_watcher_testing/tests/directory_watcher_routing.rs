use std::{fs, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, SystemTime, UNIX_EPOCH}};
use rspack_paths::InternedPath;
use rspack_util::fx_hash::FxHashSet;
use rspack_watcher::{EventAggregateHandler, EventHandler, FsEventKind, FsWatcher, FsWatcherOptions, TimeInfoEntry, testing::*};

#[derive(Clone, Default)]
struct Rec(Arc<Mutex<Vec<String>>>);
impl EventAggregateHandler for Rec {
  fn on_event_handle(&self, ch: FxHashSet<String>, _: FxHashSet<String>) { self.0.lock().expect("l").extend(ch); }
}
impl EventHandler for Rec {}

fn info(w: &FsWatcher, p: &Path) -> (Option<u64>, bool) {
  let (s, e) = (p.to_string_lossy(), w.collect_time_info_entries().0);
  let t = e.iter().find_map(|(n, v)| match v { TimeInfoEntry::Entry { timestamp, .. } if n == s.as_ref() => Some(*timestamp), _ => None });
  (t, e.iter().any(|(n, v)| n == s.as_ref() && *v == TimeInfoEntry::ExistenceOnlyTimeEntry))
}
async fn u(w: &FsWatcher, r: &Rec, p: [&[&Path]; 6]) {
  let [f0, f1, d0, d1, m0, m1] = p.map(|s| s.iter().map(|x| InternedPath::from(*x)).collect::<Vec<_>>().into_iter());
  w.watch((f0, f1), (d0, d1), (m0, m1), SystemTime::now(), Box::new(r.clone()), Box::new(r.clone())).await;
}
async fn wait(mut f: impl FnMut() -> bool) {
  let dl = std::time::Instant::now() + Duration::from_secs(5);
  while !f() { assert!(std::time::Instant::now() < dl, "timeout"); tokio::time::sleep(Duration::from_millis(15)).await; }
}

#[tokio::test]
async fn directory_watcher_routing_and_trailing_slash_preservation() {
  let ip = |s: &str| InternedPath::from(Path::new(s));
  let pairs = if cfg!(unix) {
    "/=/ ///=/ /\\=/\\ /a/b=/a/b /a/b/=/a/b /a/b///=/a/b /a/b\\=/a/b\\"
  } else {
    "/=/ ///=/ /\\=/ \\/=/ ///\\=/ /a/b=/a/b /a/b/=/a/b /a/b///=/a/b C:\\=C:\\ C:\\\\=C:\\ C:/=C:/ C:\\a\\=C:\\a C:/a/=C:/a"
  };
  for pair in pairs.split(' ') {
    let (i, e) = pair.split_once('=').expect("p");
    assert_eq!(normalize_dir_path(&ip(i)), ip(e), "{i}");
  }
  let (wm, fk) = (WatcherManager::default(), WatcherSubKind::File);
  let (src, asset, a_sl) = (ip("/s"), ip("/s/a"), ip("/s/a/"));
  assert!(wm.watch_file(&ip("/"), fk, 1).is_none() && wm.watch_file(&asset, fk, 1) == Some(src.clone()));
  assert!(!wm.get(&src).expect("s").nested_watching && wm.watch_directory(&a_sl, 2) == asset);
  assert!(wm.directories.len() == 2 && wm.get(&asset).expect("dw").nested_watching && wm.logical_directories(&asset) == [a_sl.clone()]);
  if a_sl != asset {
    wm.watch_directory(&asset, 3);
    assert_eq!(wm.logical_directories(&asset), [a_sl.clone(), asset.clone()]);
    wm.unwatch_directory(&asset);
    assert_eq!(wm.get(&asset).map(|d| d.refs), Some(1));
  }
  wm.unwatch_directory(&a_sl);
  assert!(wm.get(&asset).is_none() && wm.directories.len() == 1);
  wm.unwatch_file(&asset, fk);
  assert_eq!(wm.directories.len(), 0);

  let (mut dw, now) = (DirectoryWatcher::new(ip("/r")), SystemTime::now());
  let aged = now - Duration::from_secs(3600);
  let (miss, ctx, sub, norm, item) = (ip("/r/m"), ip("/r/c"), ip("/r/d/"), ip("/r/d"), ip("/r/i"));
  assert!(dw.set_nested_watching(true) && !dw.set_nested_watching(true) && dw.set_file_time(&miss, aged, true, true) && !dw.context_files.contains(&miss));
  assert!(dw.set_file_time(&miss, aged, false, false) && dw.set_file_time(&ctx, aged, true, false) && dw.context_files.insert(ctx.clone()));
  let safe = dw_file(&dw, &ctx).1;
  assert!(!dw.set_file_time(&ctx, aged, false, false) && dw_file(&dw, &ctx).1 == safe && dw.set_directory(&sub, aged, true) && !dw.set_directory(&ip("/r"), aged, true));
  assert!(dw.set_missing(&ctx, false) && dw.removed_times.contains_key(&ctx) && !dw_file(&dw, &ctx).0);
  assert!(dw.set_file_time(&item, aged, true, false) && dw.context_files.insert(item.clone()) && dw.set_directory(&item, now, false) && !dw_file(&dw, &item).0);
  assert!(dw.set_missing(&item, false) && !dw_file(&dw, &item).0 && !dw.context_files.contains(&item) && !dw.directories.contains(&item));
  assert!(dw.set_file_time(&ctx, now, false, false) && !dw.removed_times.contains_key(&ctx) && dw.directories.contains(&norm) && dw.directory_safe_times.contains_key(&norm));
  assert!(dw.on_directory_removed().0 == [norm] && !dw.exists_on_disk && dw.directories.is_empty());

  let (old, rep) = (UNIX_EPOCH + Duration::from_secs(1_600_000_000), UNIX_EPOCH + Duration::from_secs(1_600_000_300));
  let sl = |p: &Path| PathBuf::from(format!("{}/", p.display()));
  let wf = |p: &Path, m| { fs::write(p, "v").expect("w"); fs::File::options().write(true).open(p).expect("o").set_modified(m).expect("m"); };
  for mode in ["normal", "slash", "both"] {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path().canonicalize().expect("canon");
    let (assets, manifest) = (root.join("assets"), root.join("assets/manifest.json"));
    fs::create_dir(&assets).expect("dir");
    wf(&manifest, old);
    let d = [assets.as_path(), &sl(&assets)];
    let dirs = match mode { "normal" => &d[..1], "slash" => &d[1..], _ => &d[..] };
    let (w, r) = (FsWatcher::new(FsWatcherOptions { aggregate_timeout: Some(20), ..Default::default() }, Default::default()), Rec::default());
    u(&w, &r, [&[], &[], dirs, &[], &[], &[]]).await;
    assert!(info(&w, &manifest).0.is_some(), "{mode}");
    fs::remove_file(&manifest).expect("rm");
    wait(|| info(&w, &manifest).0.is_none()).await;
    assert!(watcher_dw_files_empty(&w, &InternedPath::from(&assets)));
    if mode == "both" {
      let (stage, icons) = (root.join("stage"), assets.join("icons"));
      let isl = sl(&icons);
      wf(&stage, old);
      u(&w, &r, [&[], &[], &[&isl], &[], &[], &[]]).await;
      fs::rename(&stage, &icons).expect("rename");
      wait(|| info(&w, &icons).0.is_some()).await;
      u(&w, &r, [&[&icons], &[], &[], &[&assets, &isl], &[], &[]]).await;
      u(&w, &r, [&[], &[&icons], &[], &[d[1]], &[], &[]]).await;
      assert_eq!(watcher_counts(&w).0, 0);
      wf(&icons, rep);
      u(&w, &r, [&[&icons], &[], &[], &[], &[], &[]]).await;
      assert_eq!(info(&w, &icons).0, Some(1_600_000_300_000));
    } else if mode == "normal" {
      let j = |s| root.join(s);
      let (dp, d2, out, gd) = (j("p"), j("p/c"), j("out"), j("gen"));
      let (man, miss, sen, item, sub) = (j("out/m"), j("out/x"), j("s"), j("out/i"), j("out/sub"));
      let _ = [&d2, &out].map(|d| fs::create_dir_all(d).expect("d"));
      let _ = [&man, &miss, &sen, &item, &sub].map(|p| wf(p, old));
      let d2s = sl(&d2);
      let has = |p: &Path| r.0.lock().expect("l").iter().any(|x| Path::new(x) == p);
      u(&w, &r, [&[], &[], &[&dp, &d2s], &[&assets], &[], &[]]).await;
      tokio::time::sleep(Duration::from_millis(80)).await;
      assert_eq!(watcher_counts(&w).0, 2);
      r.0.lock().expect("l").clear();
      fs::remove_dir(&d2).expect("rm");
      w.trigger_event(&InternedPath::from(&d2), FsEventKind::Remove);
      wait(|| has(&dp)).await;
      tokio::time::sleep(Duration::from_millis(60)).await;
      assert!(!has(&d2s), "unexpected: {:?}", r.0.lock().expect("l"));
      u(&w, &r, [&[&man, &sen], &[], &[&out], &[&dp, &d2s], &[&miss, &gd], &[]]).await;
      assert!(info(&w, &miss).0.is_some() && !info(&w, &gd).1);
      fs::create_dir(&gd).expect("mkdir");
      let ev = |p: &Path| w.trigger_event(&InternedPath::from(p), FsEventKind::Change);
      ev(&gd);
      wait(|| info(&w, &gd).1).await;
      assert!(info(&w, &gd).0.is_none());
      u(&w, &r, [&[], &[], &[], &[&out], &[], &[]]).await;
      assert!(info(&w, &miss).0.is_some());
      wf(&sen, old + Duration::from_secs(60));
      ev(&man);
      ev(&sen);
      wait(|| has(&sen)).await;
      assert!(!has(&man));
      u(&w, &r, [&[], &[&man, &sen], &[&out], &[], &[&item], &[&miss, &gd]]).await;
      for p in [&item, &sub] { let _ = fs::remove_file(p).and_then(|_| fs::create_dir(p)); ev(p); }
      wait(|| info(&w, &item).1 && info(&w, &sub).1).await;
      u(&w, &r, [&[], &[], &[&sub], &[&out], &[], &[]]).await;
      assert!(info(&w, &item).0.is_none());
      u(&w, &r, [&[], &[], &[], &[&sub], &[], &[&item]]).await;
      assert_eq!(watcher_counts(&w), (0, (0, 0)));
      #[cfg(unix)]
      {
        let (outer, target, link) = (j("outer"), j("target"), j("outer/link"));
        let _ = [&outer, &target].map(|d| fs::create_dir_all(d).expect("d"));
        let bs = target.join("theme\\");
        let _ = [target.join("tf.js"), bs.clone()].map(|p| wf(&p, old));
        std::os::unix::fs::symlink(&target, &link).expect("sym");
        u(&w, &r, [&[], &[], &[&outer, &sl(&link), &target], &[], &[], &[]]).await;
        assert!(info(&w, &bs).0.is_some() && info(&w, &target.join("theme")).0.is_none());
        u(&w, &r, [&[], &[], &[], &[&outer, &target], &[], &[]]).await;
        assert!(info(&w, &link).0.is_some() && watcher_counts(&w).0 == 2);
        u(&w, &r, [&[], &[], &[], &[&sl(&link)], &[], &[]]).await;
        assert_eq!(watcher_counts(&w), (0, (0, 0)));
      }
    }
    w.close().await.expect("close");
  }
}
