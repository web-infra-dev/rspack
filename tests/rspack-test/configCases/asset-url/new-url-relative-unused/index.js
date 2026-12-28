import fs from 'fs'
import path from 'path'

export { spawn } from './spawn.js'

const used = new URL('./used.js', import.meta.url)

it('should build when tree shaking removes a `new URL()`', () => {
	const dir = path.resolve(import.meta.dirname, `asset-${INDEX}`)
	expect(used.href.endsWith(`/asset-${INDEX}/used.js`)).toBe(true)
	expect(fs.existsSync(path.join(dir, 'used.js'))).toBe(true)
	expect(fs.existsSync(path.join(dir, 'worker.js'))).toBe(false)
})
