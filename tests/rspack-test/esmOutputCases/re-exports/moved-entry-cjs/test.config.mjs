export default {
  snapshotFileFilter(file) {
    return file === 'main.mjs' || file === 'other.mjs';
  },
};
