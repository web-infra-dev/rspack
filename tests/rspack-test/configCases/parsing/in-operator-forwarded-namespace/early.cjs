exports.b = 1;
if (!globalThis.useDep) return;
module.exports = require("./dep.mjs");
