exports.b = 1;
if (globalThis.useDep) module.exports = require("./dep.mjs");
