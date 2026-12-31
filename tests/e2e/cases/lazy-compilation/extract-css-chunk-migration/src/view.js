import './vendor/lib.css';
import { text } from './vendor/lib.js';
import { suffix } from './vendor/other.js';

export function render(root) {
  const view = document.createElement('p');
  view.className = 'view';
  view.textContent = text + suffix;
  root.appendChild(view);
}
