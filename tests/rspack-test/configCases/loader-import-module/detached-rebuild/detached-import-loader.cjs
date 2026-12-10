const path = require('node:path');

module.exports = async function () {
  this.cacheable(false);
  const round = Number(this.resourceQuery.slice(1));
  const roundState = this.detachedImportState.get(round);
  if (!roundState) {
    return 'export default 0;';
  }
  if (roundState.phase === 'clean') {
    return 'export default 1;';
  }

  const delayedRequest = `!!${path.join(__dirname, 'delayed-asset-loader.cjs')}?round=${round}!${path.join(__dirname, 'payload.js')}`;
  const failRequest = `!!${path.join(__dirname, 'delayed-asset-loader.cjs')}?fail=1&round=${round}!${path.join(__dirname, 'other-payload.js')}`;
  await Promise.all([
    this.importModule(delayedRequest),
    this.importModule(failRequest),
  ]).catch(() => {});
  await roundState.delayedStarted;
  return 'export default 0;';
};
