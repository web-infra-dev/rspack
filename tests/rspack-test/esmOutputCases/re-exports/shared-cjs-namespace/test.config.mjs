export default {
  snapshotFileFilter: file => file === 'main.mjs' || file === 'shared.mjs',
  snapshotContent(content) {
    return content
      .split('\n')
      .filter(line => /^(?:import |export |(?:var|const) lib\b|var lib_namespace )/.test(line))
      .join('\n');
  },
};
