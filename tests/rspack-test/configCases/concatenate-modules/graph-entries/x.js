import './parent';
import { value, increment } from './a';
import { other } from './b';
import url from './asset.txt';
import './before';
import './middle';
import './after';

export { increment };
export const read = () => [value, other];
export { url };
