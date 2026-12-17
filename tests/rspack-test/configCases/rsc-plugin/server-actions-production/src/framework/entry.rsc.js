import {
    loadServerAction,
    renderToReadableStream,
} from 'react-server-dom-rspack/server';
import { App } from '../App';

export const renderRscStream = () => {
    return renderToReadableStream(<App />);
};

it('should preserve all server actions in production build', async () => {
    const manifest = __rspack_rsc_manifest__;
    expect(manifest).toBeDefined();

    const { serverManifest } = manifest;
    expect(serverManifest).toBeDefined();

    const actionIds = Object.keys(serverManifest);
    expect(actionIds).toHaveLength(5);

    const results = await Promise.all(
        actionIds.map((actionId) => {
            expect(serverManifest[actionId].name).toBe(actionId);
            const action = loadServerAction(actionId);
            expect(action).toEqual(expect.any(Function));
            return action();
        }),
    );
    expect(results).toContain('saved draft');
});
