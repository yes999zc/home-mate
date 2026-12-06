// OTA card cases (contract v0.36). Run via: node tests/ota.mjs (from web/).
// Renders the real SFC with Vue's renderer; HTTP intercepted at fetch.
import assert from 'node:assert/strict'
import { createRenderer, defineComponent, h, nextTick, ref } from 'vue'
import OtaCard from '../src/components/device/OtaCard.vue'
import { t, locale } from '../src/i18n'
import type { GatewayDevice, ModeDevice } from '../src/api'

function node(tag = '', text = ''): any {
  return { tag, text, children: [], options: [], parent: null, props: {}, listeners: {}, tagName: tag.toUpperCase(),
    addEventListener(name: string, fn: unknown) { this.listeners[name] = fn },
    removeEventListener(name: string) { delete this.listeners[name] },
    setAttribute(name: string, value: unknown) { this.props[name] = value },
    removeAttribute(name: string) { delete this.props[name] },
    getRootNode() { return document },
    querySelectorAll() { return [] }, querySelector() { return null }, focus() {}, getClientRects() { return [1] },
  }
}
const teleportTarget = node('body')
const renderer = createRenderer<any, any>({
  querySelector: () => teleportTarget,
  createElement: tag => node(tag), createText: text => node('#text', text), createComment: text => node('#comment', text),
  insert(el, parent, anchor) { el.parent = parent; const at = parent.children.indexOf(anchor); if (at < 0) parent.children.push(el); else parent.children.splice(at, 0, el) },
  remove(el) { if (el.parent) { const at = el.parent.children.indexOf(el); if (at >= 0) el.parent.children.splice(at, 1) } },
  setText(el, text) { el.text = text }, setElementText(el, text) { el.text = text; el.children = [] },
  parentNode: el => el.parent, nextSibling: el => el.parent?.children[el.children.indexOf(el) + 1] ?? null,
  insertStaticContent: (c) => { const n = node('static', c); return [n, n] },
  patchProp(el, key, _old, value) { el.props[key] = value; if (key === 'type' || key === 'value') el[key] = value },
})
function all(root: any): any[] { return [root, ...root.children.flatMap(all)] }
function text(root: any): string { return root.tag === '#comment' ? '' : root.text + root.children.map(text).join('') }
function button(root: any, label: string): any {
  const found = all(root).find(n => n.tag === 'button' && text(n).trim() === label)
  assert.ok(found, `button ${label} must render`); return found
}
function mount(component: any, props: Record<string, unknown>) {
  const root = node('root'); const app = renderer.createApp(component, props); app.mount(root); return { root, app }
}
async function flush() { for (let i = 0; i < 14; i++) { await Promise.resolve(); await nextTick() } }

let calls: { path: string; method: string; body: any }[] = []
let handler: (path: string, method: string, body: any) => any
Object.assign(globalThis, { fetch: async (path: string, init: any = {}) => {
  const method = init.method ?? 'GET'; const body = init.body ? JSON.parse(init.body) : null
  calls.push({ path, method, body })
  const result = await handler(path, method, body)
  const envelope = typeof result.status === 'number' && Object.hasOwn(result, 'body')
  return new Response(JSON.stringify(envelope ? result.body : result), { status: envelope ? result.status : 200 })
} })

locale.value = 'en'

const device = { device: 'r1-a', online: true } as ModeDevice
const sha = 'a'.repeat(64)

function capableGateway(): GatewayDevice {
  return {
    stable_id: 'r1-a', model: 'r1', firmware: '1.0.0',
    capabilities: ['ota_self_install', 'play_stream'],
    audio_profile: 'default', online: true, generation: 1, last_seq: 0,
    profile_version: 'android-v2',
  }
}

function fallbackGateway(): GatewayDevice {
  return { ...capableGateway(), capabilities: ['play_stream'] }
}

const emptyChannel = { channel_url: null, artifacts: [] }
const oneArtifact = {
  channel_url: 'https://mirror.test/version.json',
  artifacts: [{
    artifact_id: sha, sha256: sha, size: 2048, version_code: 42,
    version: '1.2.3', source: 'channel' as const, added_ms: 1,
  }],
}
const statusIdle = {
  state: 'idle', stage: null, percent: null, error: null, version_code: null,
  updated_at: 1, target_sha256: null, target_version_code: null,
  capable: true, connected: true,
}

// OTA-1: a capable device gets the full loop card; channel round-trip and
// apply dispatch the fixed contract body.
{
  calls = []
  let channel: any = emptyChannel
  handler = (path, method, body) => {
    const clean = path.split('?')[0]
    if (clean === '/api/v0/ota/channel' && method === 'GET') return channel
    if (clean === '/api/v0/devices/r1-a/ota/status') return statusIdle
    if (clean === '/api/v0/devices/r1-a/ota/apply' && method === 'POST') {
      return { device: 'r1-a', state: 'pushing', token: 'otadl-x', url: 'http://127.0.0.1:8930/ota/file/otadl-x', expires_ms: 2 }
    }
    if (clean === '/api/v0/ota/channel' && method === 'PUT') {
      assert.match(body.channel_url, /^https:/, 'channel_url must be http(s)')
      return body.channel_url === '' ? emptyChannel : { ...body && emptyChannel, channel_url: body.channel_url, artifacts: channel.artifacts }
    }
    if (clean === '/api/v0/ota/channel/check' && method === 'POST') {
      return { version: '1.2.3', version_code: 42, url: 'https://mirror.test/apk', sha256: sha, size: 2048 }
    }
    if (clean === '/api/v0/ota/channel/fetch' && method === 'POST') {
      channel = oneArtifact
      return oneArtifact.artifacts[0]
    }
    return { status: 404, body: { error: 'not found' } }
  }
  const { root, app } = mount(OtaCard, { device, gatewayDevice: capableGateway() })
  await flush()
  assert.ok(text(root).includes('System upgrade (APK)'), 'full card title')
  assert.ok(text(root).includes('Local upload (soft-router mode)'))

  await button(root, 'Save channel').props.onClick(); await flush()
  const put = calls.find(c => c.method === 'PUT')
  assert.ok(put, 'channel PUT sent')

  await button(root, 'Check channel').props.onClick(); await flush()
  assert.ok(text(root).includes('1.2.3'), 'channel manifest version shown')

  await button(root, 'Download to core cache').props.onClick(); await flush()
  assert.ok(text(root).includes('versionCode 42'), 'artifact listed after fetch')

  await button(root, 'Push upgrade to this device').props.onClick(); await flush()
  const apply = calls.find(c => c.path.endsWith('/ota/apply'))
  assert.ok(apply, 'apply POST sent')
  assert.equal(apply.body.artifact_id, sha)
  assert.equal(apply.body.version_code, undefined, 'channel artifact carries its own version_code')
  app.unmount()
}

// OTA-2: apply for an upload WITHOUT version_code is blocked until the user
// fills it in; the fixed body then carries the explicit code.
{
  calls = []
  const uploaded = { channel_url: null, artifacts: [{ artifact_id: sha, sha256: sha, size: 1024, version_code: null, version: null, source: 'upload' as const, added_ms: 2 }] }
  handler = (path, method) => {
    const clean = path.split('?')[0]
    if (clean === '/api/v0/ota/channel' && method === 'GET') return uploaded
    if (clean === '/api/v0/devices/r1-a/ota/status') return statusIdle
    if (clean === '/api/v0/devices/r1-a/ota/apply' && method === 'POST') {
      return { device: 'r1-a', state: 'pushing', token: 't', url: 'http://127.0.0.1:8930/ota/file/t', expires_ms: 2 }
    }
    return { status: 404, body: { error: 'not found' } }
  }
  const { root, app } = mount(OtaCard, { device, gatewayDevice: capableGateway() })
  await flush()
  const radio = all(root).find(n => n.tag === 'input' && n.props.type === 'radio')
  assert.ok(radio, 'artifact radio renders')
  // v-model on radio compiles to onUpdate:modelValue (+ vModelRadio directive,
  // whose DOM listeners the mock host does not dispatch).
  radio.props['onUpdate:modelValue']?.(sha)
  await flush()
  await button(root, 'Push upgrade to this device').props.onClick(); await flush()
  assert.ok(
    !calls.some(c => c.path.endsWith('/ota/apply')),
    'apply must be refused while version_code is missing',
  )
  assert.ok(text(root).includes('no recorded versionCode'), 'reason shown')

  const numberInput = all(root).find(n => n.tag === 'input' && n.props.type === 'number')
  assert.ok(numberInput, 'versionCode input appears for uploads')
  numberInput.props['onUpdate:modelValue']?.(42)
  await flush()
  await button(root, 'Push upgrade to this device').props.onClick(); await flush()
  const apply = calls.find(c => c.path.endsWith('/ota/apply'))
  assert.ok(apply, 'apply sent after versionCode filled')
  assert.equal(apply.body.version_code, 42)
  app.unmount()
}

// OTA-3: live progress renders the contract stage chain; failure shows the
// reason and the retry action re-applies the SAME artifact.
{
  calls = []
  let st: any = {
    state: 'device_downloading', stage: 'downloading', percent: 35, error: null,
    version_code: null, updated_at: 1, target_sha256: sha, target_version_code: 42,
    capable: true, connected: true,
  }
  handler = (path, method) => {
    const clean = path.split('?')[0]
    if (clean === '/api/v0/ota/channel' && method === 'GET') return oneArtifact
    if (clean === '/api/v0/devices/r1-a/ota/status') return st
    if (clean === '/api/v0/devices/r1-a/ota/apply' && method === 'POST') {
      return { device: 'r1-a', state: 'pushing', token: 't2', url: 'http://127.0.0.1:8930/ota/file/t2', expires_ms: 2 }
    }
    return { status: 404, body: { error: 'not found' } }
  }
  const { root, app } = mount(OtaCard, { device, gatewayDevice: capableGateway() })
  await flush()
  assert.ok(text(root).includes('Downloading'), 'live stage label')
  assert.ok(text(root).includes('Verifying'))
  assert.ok(text(root).includes('Installing & rebooting'))
  assert.ok(text(root).includes('Online (updated)'))
  assert.ok(text(root).includes('35%'), 'percent rendered')

  // Failure + retry: a fresh mount reads the (now failed) status — the same
  // view the poll loop would settle on after its 2 s tick.
  st = { ...st, state: 'failed', error: 'download_failed' }
  const r3 = mount(OtaCard, { device, gatewayDevice: capableGateway() })
  await flush()
  assert.ok(text(r3.root).includes('Upgrade failed: download_failed'), 'failure reason shown')
  const retry = button(r3.root, 'Retry upgrade')
  await retry.props.onClick(); await flush()
  const apply = calls.find(c => c.path.endsWith('/ota/apply'))
  assert.ok(apply, 'retry re-applies')
  assert.equal(apply.body.artifact_id, sha, 'retry targets the SAME artifact (resume contract)')
  assert.equal(apply.body.version_code, 42, 'retry re-sends the same version_code')
  app.unmount()
  r3.app.unmount()
}

// OTA-4: Android WITHOUT the capability → fallback card only; other devices
// without the capability → the card renders nothing at all.
{
  handler = () => emptyChannel
  const { root, app } = mount(OtaCard, { device, gatewayDevice: fallbackGateway() })
  await flush()
  assert.ok(
    text(root).includes('does not declare ota_self_install yet'),
    'fallback hint names the capability gap',
  )
  assert.ok(text(root).includes('No cached packages'), 'fallback empty note')
  assert.ok(
    !text(root).includes('Push upgrade to this device'),
    'no apply button without the capability',
  )
  app.unmount()

  const linuxGateway = { ...fallbackGateway(), profile_version: null, stable_id: 'dot2-d' }
  const { root: root2, app: app2 } = mount(OtaCard, {
    device: { device: 'dot2-d', online: true } as ModeDevice,
    gatewayDevice: linuxGateway,
  })
  await flush()
  assert.equal(text(root2).trim(), '', 'non-Android non-capable card is hidden')
  app2.unmount()
}

// OTA-5: bilingual parity — every OTA key resolves in both locales (a missing
// or extra key is a compile error already; this asserts non-empty copy too).
{
  const keys = [
    'otaCardTitle', 'otaStateDownloading', 'otaStateVerifying', 'otaStateInstalling',
    'otaStateDone', 'otaChannelTitle', 'otaUploadTitle', 'otaApply', 'otaRetry',
    'otaLiveFailed', 'otaFallbackHint',
  ] as const
  for (const l of ['en', 'zh'] as const) {
    locale.value = l
    for (const k of keys) {
      const v = t(k)
      assert.ok(v && v !== k, `${l}.${k} must have real copy`)
    }
  }
  locale.value = 'en'
}

// OTA-6: switching device prop dynamically clears stale status, refetches
// immediately for the new device, and discards out-of-order stale responses.
{
  calls = []
  let resolveStaleA!: (v: any) => void
  const staleAPromise = new Promise((resolve) => { resolveStaleA = resolve })
  handler = (path, method) => {
    const clean = path.split('?')[0]
    if (clean === '/api/v0/ota/channel' && method === 'GET') return oneArtifact
    if (clean === '/api/v0/devices/r1-a/ota/status') return staleAPromise
    if (clean === '/api/v0/devices/r1-b/ota/status') {
      return {
        state: 'device_downloading', stage: 'downloading', percent: 77, error: null,
        version_code: null, updated_at: 2, target_sha256: sha, target_version_code: 42,
        capable: true, connected: true,
      }
    }
    return { status: 404, body: { error: 'not found' } }
  }
  const currentDevice = ref<ModeDevice>({ device: 'r1-a', online: true } as ModeDevice)
  const currentGw = ref<GatewayDevice>(capableGateway())
  const Host = defineComponent({
    setup() {
      return () => h(OtaCard, { device: currentDevice.value, gatewayDevice: currentGw.value })
    },
  })
  const { root, app } = mount(Host, {})
  await flush()
  assert.ok(
    calls.some(c => c.path === '/api/v0/devices/r1-a/ota/status'),
    'initial mount must request status for r1-a',
  )

  // Switch device prop while r1-a response is still in flight.
  currentDevice.value = { device: 'r1-b', online: true } as ModeDevice
  currentGw.value = { ...capableGateway(), stable_id: 'r1-b' }
  await flush()
  assert.ok(
    calls.some(c => c.path === '/api/v0/devices/r1-b/ota/status'),
    'switching device prop must immediately refetch status for r1-b',
  )
  assert.ok(text(root).includes('77%'), 'r1-b live progress must render')

  // Now resolve the delayed r1-a status with an error; it must be discarded.
  resolveStaleA({
    state: 'failed', stage: 'downloading', percent: null, error: 'stale_r1_a_error',
    version_code: null, updated_at: 1, target_sha256: sha, target_version_code: 42,
    capable: true, connected: true,
  })
  await flush()
  assert.ok(
    !text(root).includes('stale_r1_a_error'),
    'out-of-order response for previous device must be discarded',
  )
  assert.ok(text(root).includes('77%'), 'current device status must remain intact')
  app.unmount()
}

console.log('OTA-01..06: capability gating, channel check/fetch/apply, upload version_code rule, live stages, retry-same-artifact, fallback/hidden gating, bilingual parity and device-switch stale-response guard passed')
