module.exports = {
  findBundle() {
    return [
      'local.js',
      'consume-fallback.js',
      'consume-singleton.js',
      'direct-runtime.js',
      'worker-host.js',
    ];
  },
};
