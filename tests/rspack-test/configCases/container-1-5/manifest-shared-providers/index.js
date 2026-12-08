const fs = require('fs');
const path = require('path');

const readJson = (name) =>
  JSON.parse(fs.readFileSync(path.join(__dirname, '..', name), 'utf8'));

it('records each registered provider with its own assets', async () => {
  await __webpack_init_sharing__('default');
  for (const suffix of ['', '-stats']) {
    const output = readJson(`analyzed${suffix}.json`);
    const shared = output.shared.find((item) => item.name === 'multiple');
    expect(shared.id).toBe('shared_providers:multiple');
    expect(
      shared.providers.map(({ version, import: request }) => [
        version,
        request,
      ]),
    ).toEqual([
      ['1.0.0', './first.js'],
      ['2.0.0', './second.js'],
    ]);
    for (const [index, provider] of shared.providers.entries()) {
      const factory =
        await __webpack_share_scopes__.default.multiple[provider.version].get();
      const marker = factory().default;
      expect(marker).toBe(
        `provider-${index === 0 ? 'first' : 'second'}-marker`,
      );
      expect(provider.assets.js.sync.length).toBeGreaterThan(0);
      const source = provider.assets.js.sync
        .map((asset) =>
          fs.readFileSync(path.join(__dirname, '..', asset), 'utf8'),
        )
        .join('\n');
      expect(source).toContain(marker);
      expect(source).not.toContain(
        `provider-${index === 0 ? 'second' : 'first'}-marker`,
      );
    }
    for (const name of ['single', 'consumer-only']) {
      expect(
        output.shared.find((item) => item.name === name),
      ).not.toHaveProperty('providers');
    }
    for (const item of readJson(`disabled${suffix}.json`).shared) {
      expect(item).not.toHaveProperty('providers');
    }
  }
});
