const names = [
  'native-default',
  'native-explicit',
  'extract-default',
  'extract-explicit',
];

/** @type {import("../../../..").TConfigCaseConfig} */
export default {
  findBundle(i) {
    return [`./${names[i]}-main.js`];
  },
};
