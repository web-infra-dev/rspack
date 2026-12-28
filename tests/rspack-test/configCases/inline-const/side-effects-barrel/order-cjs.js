module.exports = function () {
  return (globalThis[BUNDLE_KEY] ??= {}).orderReady;
};
