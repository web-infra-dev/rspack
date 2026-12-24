const load = require.context(".", false, /^\.\/cycle\.js$/);
exports.initial = load("./cycle.js").seed();
