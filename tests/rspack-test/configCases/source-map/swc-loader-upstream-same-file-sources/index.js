import fs from 'node:fs';
import { SourceMapConsumer } from 'source-map';
import appScript from './app.vue?script&lang=js';
import appTemplate from './app.vue?template';
import cardScript from './components/card.vue?script&lang=js';
import cardTemplate from './components/card.vue?template';
import dialogScript from './components/dialog.vue?script&lang=js';
import dialogTemplate from './components/dialog.vue?template';
import setupScript from './components/setup.vue?script&lang=js';
import setupTemplate from './components/setup.vue?template';

it('should keep the original file apart from its compiled blocks', async () => {
  const lines = fs.readFileSync(__filename, 'utf-8').split('\n');
  const map = JSON.parse(fs.readFileSync(`${__filename}.map`, 'utf-8'));

  await SourceMapConsumer.with(map, null, (consumer) => {
    const findOriginal = (text) => {
      const index = lines.findIndex((line) => line.includes(text));
      const { source } = consumer.originalPositionFor({
        line: index + 1,
        column: lines[index].indexOf(text),
      });
      return { source, content: consumer.sourceContentFor(source) };
    };

    // The consumer normalizes `webpack:///./a.js` and `webpack:///a.js` to the same URL.
    expect(new Set(consumer.sources).size).toBe(map.sources.length);
    for (const script of [appScript, cardScript, dialogScript, setupScript]) {
      expect(findOriginal(script).content).toContain('<template>');
    }
    for (const template of [
      appTemplate,
      cardTemplate,
      dialogTemplate,
      setupTemplate,
    ]) {
      expect(findOriginal(template).content).toBe(
        `export default '${template}';`,
      );
    }
    // Without babel-loader, the original file has the plain name.
    expect(findOriginal(appScript).source).toMatch(/\/app\.vue$/);
    expect(findOriginal(cardScript).source).toMatch(/\/components\/card\.vue$/);
  });
});
