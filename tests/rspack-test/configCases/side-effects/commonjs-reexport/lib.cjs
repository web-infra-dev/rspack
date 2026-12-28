exports.format = require("./format.cjs");
exports.version = require("./package.json").version;
exports.readAnswer = require("./values.cjs").readAnswer;
exports.unused = require("./unused.cjs").unused;
exports.lazy = require("./lazy.cjs").lazy;
exports.load = require("./lazy.cjs").load;
const local = (exports.alias = () => require("./values.cjs").localValue());
exports.localResult = local();
