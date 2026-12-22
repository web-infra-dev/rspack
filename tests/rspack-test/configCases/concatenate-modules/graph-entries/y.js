import './parent';
import { value } from './a';
import { other } from './b';
import url from './asset.txt';
import './before';
import './after';

export const read = () => [value, other];
export { url };
