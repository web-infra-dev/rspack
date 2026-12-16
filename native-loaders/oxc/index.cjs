const { name, library } = require('./platform.cjs');
module.exports = require.resolve(`${name}/${library}`);
