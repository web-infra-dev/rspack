import { increment } from './counter';
import { step } from './step';

const { next } = require('./mid');
export const counts = [increment(), step(), next()];
