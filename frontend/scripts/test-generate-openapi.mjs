import assert from 'node:assert/strict'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, unlinkSync, utimesSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import test from 'node:test'

const script = fileURLToPath(new URL('./generate-openapi.mjs', import.meta.url))
const modules = fileURLToPath(new URL('../node_modules', import.meta.url))
const old = new Date('2001-01-01T00:00:00Z')
const document = (name) => ({
  openapi: '3.0.3',
  info: { title: 'Owned fixture', version: '1' },
  paths: {},
  components: { schemas: { [name]: { type: 'object', properties: { id: { type: 'string' } } } } },
})

function fixture(run) {
  const root = mkdtempSync(path.join(os.tmpdir(), 'forge-openapi-'))
  try {
    mkdirSync(path.join(root, 'scripts'))
    copyFileSync(script, path.join(root, 'scripts/generate-openapi.mjs'))
    symlinkSync(modules, path.join(root, 'node_modules'), 'junction')
    const input = path.join(root, 'openapi.yaml')
    const output = path.join(root, 'src/api/schema.d.ts')
    writeFileSync(input, JSON.stringify(document('Thing')))
    const generate = () => {
      const result = spawnSync(process.execPath, ['scripts/generate-openapi.mjs'], {
        cwd: root, encoding: 'utf8', env: { ...process.env, SPEC: input },
      })
      assert.ifError(result.error)
      return result
    }
    const first = generate()
    assert.equal(first.status, 0, first.stderr)
    run({ root, input, output, generate, original: readFileSync(output) })
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
}

test('identical generated declarations preserve bytes and mtime', () => {
  fixture(({ output, generate, original }) => {
    utimesSync(output, old, old)
    const before = statSync(output).mtimeMs
    const result = generate()
    assert.equal(result.status, 0, result.stderr)
    assert.deepEqual(readFileSync(output), original)
    assert.equal(statSync(output).mtimeMs, before)
  })
})

test('changed, missing and invalid inputs keep the existing generator contract', () => {
  fixture(({ root, input, output, generate, original }) => {
    for (const corrupt of [
      original.subarray(0, original.length - 1),
      Buffer.concat([original, Buffer.from('extra')]),
      Buffer.from(original.toString().replace('Thing', 'Wrong')),
    ]) {
      writeFileSync(output, corrupt)
      const result = generate()
      assert.equal(result.status, 0, result.stderr)
      assert.deepEqual(readFileSync(output), original)
    }
    unlinkSync(output)
    assert.equal(generate().status, 0)
    assert.deepEqual(readFileSync(output), original)
    writeFileSync(input, JSON.stringify(document('Renamed')))
    utimesSync(input, old, old)
    assert.equal(generate().status, 0)
    assert.match(readFileSync(output, 'utf8'), /Renamed:/)
    assert.doesNotMatch(readFileSync(output, 'utf8'), /Thing:/)
    // SPEC may use relative external references; do not replace this with a closed-schema wrapper.
    writeFileSync(path.join(root, 'model.yaml'), JSON.stringify({ type: 'object', properties: { external: { type: 'boolean' } } }))
    const referenced = document('Referenced')
    referenced.components.schemas.Referenced = { $ref: './model.yaml' }
    writeFileSync(input, JSON.stringify(referenced))
    assert.equal(generate().status, 0)
    assert.match(readFileSync(output, 'utf8'), /external\?: boolean/)
    const valid = readFileSync(output)
    utimesSync(output, old, old)
    const before = statSync(output).mtimeMs
    writeFileSync(input, '{invalid')
    assert.notEqual(generate().status, 0)
    assert.deepEqual(readFileSync(output), valid)
    assert.equal(statSync(output).mtimeMs, before)
  })
})
