const { evaluations } = require('./state.js');

evaluations.push('cjs-symbol');

const esModuleKey = '__es' + 'Module';
exports[esModuleKey] = true;
exports.value = 123;
Object.defineProperty(exports, Symbol.isConcatSpreadable, { value: false });
