exports.format = require("./format.cjs");
exports.version = require("./package.json").version;
exports.label = require("./values.cjs").label;
exports.literalDefault = require("./values.cjs").default;
exports.data = require("./package.json");
exports.raw = require("./with-default.cjs");
exports.colors = require("./package.json").config.theme.colors;
