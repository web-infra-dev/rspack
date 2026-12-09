const direct = import.meta.rstest;
const optional = import.meta.rstest?.source;
const { rstest: destructured } = import.meta;
const { rstest: { source: destructuredSource } = {} } = import.meta;
const type = typeof import.meta.rstest;
let branch = false;
if (import.meta.rstest) {
  branch = true;
}

module.exports = {
  branch,
  destructured,
  destructuredSource,
  direct,
  optional,
  type,
};
