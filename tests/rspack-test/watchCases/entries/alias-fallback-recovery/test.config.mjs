export default {
  waitForInitialWatchFiles: ['custom.js'],
  findBundle() {
    return ['main.js', 'document.js'];
  },
};
