export default {
  snapshotFileFilter(file) {
    return file === 'main.mjs';
  },
  snapshotContent(content) {
    return content.match(/^(?:import|export) .+$/gm).join('\n');
  },
};
