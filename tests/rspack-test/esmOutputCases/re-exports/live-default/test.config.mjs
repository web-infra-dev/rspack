export default {
  snapshotFileFilter(file) {
    return file === 'shared.mjs' || file === 'main.mjs';
  },
};
