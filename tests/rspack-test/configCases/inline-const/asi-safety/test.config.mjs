/** @type {import("../../../..").TConfigCaseConfig} */
export default {
  findBundle(i) {
    return i === 3 ? "bundle.3.mjs" : `bundle.${i}.js`;
  },
};
