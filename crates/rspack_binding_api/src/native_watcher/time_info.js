// eslint-disable-next-line @typescript-eslint/no-unused-expressions -- Rust's env.run_script returns this function.
(paths => times => {
  const entries = new Array(times.length / 3);
  for (let i = 0; i < entries.length; i++) {
    const path = paths[i];
    const safeTime = times[3 * i];
    const timestamp = times[3 * i + 1];
    if (safeTime < 0) {
      entries[i] = { path, existenceOnly: true };
    } else if (timestamp < 0) {
      entries[i] = { path, existenceOnly: false, safeTime };
    } else {
      entries[i] = {
        path,
        existenceOnly: false,
        safeTime,
        timestamp,
        accuracy: times[3 * i + 2],
      };
    }
  }
  return { entries, missing: paths.slice(entries.length) };
});
