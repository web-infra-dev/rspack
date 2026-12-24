const names = [
  'native-default',
  'native-dev-default',
  'native-explicit',
  'native-plugin-same-value',
  'native-plugin-replace-object',
  'native-plugin-replace-frozen-and-detached',
  'native-plugin-replace-fresh-explicit',
  'native-plugin-replace-then-same-value',
  'native-plugin-replace-optimization',
  'native-explicit-object-threshold',
  'native-cache-group-explicit',
  'native-min-size-reduction',
  'native-named-group-min-size-reduction',
  'native-exclude-css-size-type',
  'extract-default',
  'extract-plugin-replace-object',
  'extract-explicit',
];

/** @type {import("../../../..").TConfigCaseConfig} */
export default {
  findBundle(i) {
    return [`./${names[i]}-main.js`];
  },
};
