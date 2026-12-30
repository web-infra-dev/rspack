import { next } from './mid';

const { step } = require('./step');
const { increment } = require('./counter');
console.log(next(), step(), increment());
