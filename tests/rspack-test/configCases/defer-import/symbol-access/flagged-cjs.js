const { evaluations } = require('./state.js');

evaluations.push('flagged-cjs');

const esModuleKey = '__es' + 'Module';
module.exports[esModuleKey] = true;
module.exports.value = 77;
