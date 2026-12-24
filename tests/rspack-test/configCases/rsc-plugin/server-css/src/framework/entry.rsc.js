import { renderToReadableStream } from 'react-server-dom-rspack/server';
import { Page1 } from '../pages/Page1';
import { Page1Nested } from '../pages/Page1Nested';
import { Page2 } from '../pages/Page2';
import { Root } from '../Root';

export const renderRscStream = () => {
	return renderToReadableStream(<Root />);
};

it('should expose entry CSS only for server-entry components', async () => {
	expect(Root.entryCssFiles).toBeUndefined();

	expect(Page1.entryCssFiles).toBeDefined();
	expect(Page1.entryCssFiles.length).toBe(2);
	for (const file of Page1.entryCssFiles) {
		expect(file).toMatch(/\.css$/);
	}

	expect(Page1Nested.entryCssFiles).toBeDefined();
	expect(Page1Nested.entryCssFiles.length).toBe(1);
	expect(Page1Nested.entryCssFiles[0]).toMatch(/\.css$/);

	expect(Page2.entryCssFiles).toBeDefined();
	expect(Page2.entryCssFiles.length).toBe(2);
	for (const file of Page2.entryCssFiles) {
		expect(file).toMatch(/\.css$/);
	}

	const sharedCss = Page1.entryCssFiles.filter(file =>
		Page2.entryCssFiles.includes(file)
	);
	expect(sharedCss.length).toBe(1);
	expect(Page1Nested.entryCssFiles).not.toContain(sharedCss[0]);
	expect(Page1.entryCssFiles).not.toContain(Page1Nested.entryCssFiles[0]);
	expect(Page2.entryCssFiles).not.toContain(Page1Nested.entryCssFiles[0]);
});
