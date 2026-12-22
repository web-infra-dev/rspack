import plain from './plain.js';
import text from './plain.js' with { type: 'text' };
import bytes from './plain.js' with { type: 'bytes' };
import cssUrl from './example.css';
import cssText from './example.css' with { type: 'text' };
import transformed from './plain.js?transform' with { type: 'text' };

const source = 'export default "__MARK__";';

it('should skip JavaScript loaders for text imports', async () => {
  expect(plain).toBe('compiled');
  expect(text).toBe(source);
  const mod = await import('./plain.js?dynamic', { with: { type: 'text' } });
  expect(mod.default).toBe(source);
});

it('should skip JavaScript loaders for bytes imports', async () => {
  const decoder = new TextDecoder();
  expect(bytes.constructor.name).toBe('Uint8Array');
  expect(decoder.decode(bytes)).toBe(source);
  const mod = await import('./plain.js?dynamic', { with: { type: 'bytes' } });
  expect(decoder.decode(mod.default)).toBe(source);
});

it('should skip asset/resource rules for text imports', () => {
  expect(cssUrl).toMatch(/\.css$/);
  expect(cssText).toBe('body { color: red; }');
});

it('should apply loaders matching import attributes', () => {
  expect(transformed).toBe('export default "compiled";');
});
