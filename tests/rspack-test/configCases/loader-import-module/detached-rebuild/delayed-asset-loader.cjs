module.exports = async function () {
  this.cacheable(false);
  const { fail, round } = this.getOptions();
  if (fail) {
    throw new Error('fast fail');
  }
  const roundState = this.detachedImportState.get(Number(round));
  roundState.onDelayedStarted();
  await roundState.releaseDelayed;
  this.emitFile(`stale-${round}.txt`, `stale-${round}`);
  return `export default ${Number(round)};`;
};
