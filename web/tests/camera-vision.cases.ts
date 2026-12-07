import assert from 'node:assert/strict'
import { createRenderer, nextTick, ref } from 'vue'
import VisionCard from '../src/components/service/VisionCard.vue'
import DeviceListCard from '../src/components/device/DeviceListCard.vue'
import CameraSnapshotCard from '../src/components/device/CameraSnapshotCard.vue'
import { locale, t } from '../src/i18n'
import zhServices from '../src/i18n/zh/services'
import enServices from '../src/i18n/en/services'
import zhDevices from '../src/i18n/zh/devices'
import enDevices from '../src/i18n/en/devices'

function node(tag = '', text = ''): any {
  return {
    tag,
    text,
    children: [],
    parent: null,
    props: {},
    listeners: {},
    tagName: tag.toUpperCase(),
    addEventListener(name: string, fn: unknown) {
      this.listeners[name] = fn
    },
    removeEventListener(name: string) {
      delete this.listeners[name]
    },
    setAttribute(name: string, value: unknown) {
      this.props[name] = value
    },
    removeAttribute(name: string) {
      delete this.props[name]
    },
    getRootNode() {
      return document
    },
    querySelectorAll() {
      return []
    },
    querySelector() {
      return null
    },
    focus() {},
    getClientRects() {
      return [1]
    },
  }
}

const teleportTarget = node('body')
const renderer = createRenderer<any, any>({
  querySelector: () => teleportTarget,
  createElement: (tag) => node(tag),
  createText: (text) => node('#text', text),
  createComment: (text) => node('#comment', text),
  insert(el, parent, anchor) {
    el.parent = parent
    const at = parent.children.indexOf(anchor)
    if (at < 0) parent.children.push(el)
    else parent.children.splice(at, 0, el)
  },
  remove(el) {
    if (el.parent) el.parent.children.splice(el.parent.children.indexOf(el), 1)
  },
  setText(el, text) {
    el.text = text
  },
  setElementText(el, text) {
    el.text = text
    el.children = []
  },
  parentNode: (el) => el.parent,
  nextSibling: (el) => el.parent?.children[el.parent.children.indexOf(el) + 1] ?? null,
  insertStaticContent: (c) => {
    const n = node('#static', c)
    return [n, n]
  },
  patchProp(el, key, _old, value) {
    el.props[key] = value
    if (key === 'type' || key === 'value' || key === 'checked') el[key] = value
  },
})

function all(root: any): any[] {
  return [root, ...root.children.flatMap(all)]
}
function text(root: any): string {
  return root.tag === '#comment' ? '' : root.text + root.children.map(text).join('')
}
function button(root: any, label: string): any {
  const found = all(root).find((n) => n.tag === 'button' && text(n).trim().includes(label))
  assert.ok(
    found,
    `button "${label}" must render; got: ${all(root)
      .filter((n) => n.tag === 'button')
      .map((b) => text(b).trim())
      .join(' | ')}`,
  )
  return found
}
function edit(el: any, value: unknown) {
  el.props['onUpdate:modelValue']?.(value)
  el.props.onInput?.({ target: { value } })
  el.props.onChange?.({ target: { value, checked: value } })
}
async function flush() {
  for (let i = 0; i < 16; i++) {
    await Promise.resolve()
    await nextTick()
  }
}

let calls: { path: string; method: string; body: any; signal?: AbortSignal }[] = []
let handler: (path: string, method: string, body: any, init?: any) => any = () => ({})
Object.assign(globalThis, {
  fetch: async (path: string, init: any = {}) => {
    const method = init.method ?? 'GET'
    const body = init.body ? JSON.parse(init.body) : null
    calls.push({ path, method, body, signal: init.signal })
    const result = await handler(path, method, body, init)
    const envelope =
      result && typeof result === 'object' && typeof result.status === 'number' && Object.hasOwn(result, 'body')
    return new Response(JSON.stringify(envelope ? result.body : result), {
      status: envelope ? result.status : 200,
      headers: { 'Content-Type': 'application/json' },
    })
  },
})

// ── CV-04 (first): 100% zh / en i18n key parity for services and devices ──
{
  const zhSvcKeys = Object.keys(zhServices).sort()
  const enSvcKeys = Object.keys(enServices).sort()
  assert.deepEqual(zhSvcKeys, enSvcKeys, 'zh/services and en/services keys must match 1:1')

  const zhDevKeys = Object.keys(zhDevices).sort()
  const enDevKeys = Object.keys(enDevices).sort()
  assert.deepEqual(zhDevKeys, enDevKeys, 'zh/devices and en/devices keys must match 1:1')
}

// ── CV-01: VisionCard load, dirty-draft protection, save, blank key omit, clear key, test probe ──
{
  locale.value = 'en'
  calls = []
  let serverState = {
    enabled: false,
    base_url: '',
    model: '',
    timeout_secs: 20,
    thinking: 'disabled',
    api_key_set: false,
    ready: false,
    state: 'unconfigured',
  }
  let probeReply: any = {
    ok: true,
    state: 'ready',
    model: 'qwen2.5-vl',
    sample: 'OK',
    http_requests: 1,
    latency_ms: 42,
  }

  handler = (path, method, body) => {
    if (path === '/api/v0/config/services/vision' && method === 'GET') {
      return serverState
    }
    if (path === '/api/v0/config/services/vision' && method === 'PUT') {
      const apiKeySet =
        body.api_key === ''
          ? false
          : body.api_key
            ? true
            : serverState.api_key_set
      const ready = Boolean(body.enabled && body.base_url && body.model)
      serverState = {
        enabled: Boolean(body.enabled),
        base_url: body.base_url ?? '',
        model: body.model ?? '',
        timeout_secs: body.timeout_secs ?? 20,
        thinking: body.thinking ?? serverState.thinking,
        api_key_set: apiKeySet,
        ready,
        state: !body.enabled ? 'disabled' : ready ? 'ready' : 'unconfigured',
      }
      return serverState
    }
    if (path === '/api/v0/config/services/vision/test' && method === 'POST') {
      return probeReply
    }
    return {}
  }

  const root = node('root')
  const app = renderer.createApp(VisionCard)
  app.mount(root)
  await flush()

  assert.ok(text(root).includes(t('searchStateUnconfigured')))
  assert.ok(text(root).includes(t('apiKeyUnset')))

  const inputs = all(root).filter((n) => n.tag === 'input')
  const checkbox = inputs.find((n) => n.type === 'checkbox')
  const textInputs = inputs.filter((n) => n.type === 'text')
  const pwInput = inputs.find((n) => n.type === 'password')
  assert.ok(checkbox && textInputs.length >= 3 && pwInput)

  // Fill enabled, baseUrl, model, timeout, apiKey -> Save sends api_key and clears password input.
  edit(checkbox, true)
  edit(textInputs[0], 'https://api.openai.com/v1')
  edit(textInputs[1], 'qwen2.5-vl')
  edit(textInputs[2], '15')
  edit(pwInput, 'sk-cv01-secret')
  await flush()

  await button(root, t('visionSave')).props.onClick()
  await flush()

  const put1 = calls.find((c) => c.path === '/api/v0/config/services/vision' && c.method === 'PUT')
  assert.ok(put1)
  assert.equal(put1.body.enabled, true)
  assert.equal(put1.body.base_url, 'https://api.openai.com/v1')
  assert.equal(put1.body.model, 'qwen2.5-vl')
  assert.equal(put1.body.timeout_secs, 15)
  assert.equal(put1.body.thinking, 'disabled')
  assert.equal(put1.body.api_key, 'sk-cv01-secret')
  assert.ok(text(root).includes(t('searchStateReady')))
  assert.ok(text(root).includes(t('apiKeySet')))

  // Save with blank api_key omits `api_key` from PUT payload and supports switching thinking to '' and 'enabled'.
  calls = []
  const textInputs2 = all(root).filter((n) => n.tag === 'input' && n.type === 'text')
  const thinkingSelect = all(root).find((n) => n.tag === 'select')
  assert.ok(thinkingSelect, 'VisionCard must render thinking mode <select>')
  const optionValues = all(thinkingSelect)
    .filter((n) => n.tag === 'option')
    .map((n) => n.props.value)
  assert.deepEqual(optionValues, ['disabled', '', 'enabled'])
  edit(textInputs2[1], 'gpt-4o-mini')
  edit(thinkingSelect, '')
  await flush()
  await button(root, t('visionSave')).props.onClick()
  await flush()
  const put2 = calls.find((c) => c.method === 'PUT')
  assert.ok(put2)
  assert.equal(Object.hasOwn(put2.body, 'api_key'), false, 'blank apiKey must omit api_key')
  assert.equal(put2.body.model, 'gpt-4o-mini')
  assert.equal(put2.body.thinking, '')

  calls = []
  edit(thinkingSelect, 'enabled')
  await flush()
  await button(root, t('visionSave')).props.onClick()
  await flush()
  const put2b = calls.find((c) => c.method === 'PUT')
  assert.ok(put2b)
  assert.equal(put2b.body.thinking, 'enabled')

  // Dirty draft protection: failed Reload must preserve dirty draft (no stale clobber).
  let failGet = true
  const baseHandler = handler
  handler = (path, method, body, init) => {
    if (path === '/api/v0/config/services/vision' && method === 'GET' && failGet) {
      return { status: 400, body: { error: 'vision reload failed temporarily' } }
    }
    return baseHandler(path, method, body, init)
  }
  const textInputs3 = all(root).filter((n) => n.tag === 'input' && n.type === 'text')
  edit(textInputs3[1], 'unsaved-draft-model')
  await flush()
  assert.equal(
    all(root).filter((n) => n.tag === 'input' && n.type === 'text')[1].props.value,
    'unsaved-draft-model',
  )
  await button(root, t('reload')).props.onClick()
  await flush()
  assert.equal(
    all(root).filter((n) => n.tag === 'input' && n.type === 'text')[1].props.value,
    'unsaved-draft-model',
    'failed reload() must NOT clobber dirty draft',
  )
  assert.ok(text(root).includes('vision reload failed temporarily'))

  // Clean reload succeeds and resets back to server value.
  failGet = false
  handler = baseHandler
  await button(root, t('reload')).props.onClick()
  await flush()
  assert.equal(
    all(root).filter((n) => n.tag === 'input' && n.type === 'text')[1].props.value,
    'gpt-4o-mini',
  )

  // Test button (ok: true then ok: false).
  await button(root, t('visionTest')).props.onClick()
  await flush()
  assert.ok(text(root).includes('qwen2.5-vl') && text(root).includes('42ms'))

  probeReply = {
    ok: false,
    state: 'ready',
    code: 'VISION_HTTP',
    detail: 'upstream 502',
    http_requests: 1,
    latency_ms: 12,
  }
  await button(root, t('visionTest')).props.onClick()
  await flush()
  assert.ok(text(root).includes('upstream 502'))

  // Clear Key sends explicit `api_key: ''`.
  calls = []
  await button(root, t('visionApiKeyClear')).props.onClick()
  await flush()
  const putClear = calls.find((c) => c.method === 'PUT')
  assert.ok(putClear)
  assert.equal(putClear.body.api_key, '')
  assert.ok(text(root).includes(t('apiKeyUnset')))

  // Bilingual switch zh <-> en.
  locale.value = 'zh'
  await flush()
  assert.ok(text(root).includes('视觉模型（Vision）'))
  locale.value = 'en'
  await flush()

  app.unmount()
}

// ── CV-02: DeviceListCard renders Camera Ready badge only for camera-capable devices ──
{
  locale.value = 'en'
  const root = node('root')
  const app = renderer.createApp(DeviceListCard, {
    devices: [
      { device: 'esp32-cam', assistant_state: 'idle' } as any,
      { device: 'dot2-plain', assistant_state: 'idle' } as any,
    ],
    gatewayDevices: [
      {
        stable_id: 'esp32-cam',
        model: 'chd-esp32s3-box-lcd35',
        firmware: '0.4.0',
        online: true,
        capabilities: ['audio_out', 'camera'],
      } as any,
      {
        stable_id: 'dot2-plain',
        model: 'phicomm-r1',
        firmware: '0.3.0',
        online: true,
        capabilities: ['audio_out'],
      } as any,
    ],
    meta: {},
    selectedId: 'esp32-cam',
  })
  app.mount(root)
  await flush()

  const rows = all(root).filter((n) => n.tag === 'button' && String(n.props.class ?? '').includes('devlist__row'))
  assert.equal(rows.length, 2)
  assert.ok(text(rows[0]).includes('Camera Ready'))
  assert.ok(!text(rows[1]).includes('Camera Ready'))

  locale.value = 'zh'
  await flush()
  assert.ok(text(rows[0]).includes('摄像头就绪'))
  assert.ok(!text(rows[1]).includes('摄像头就绪'))
  locale.value = 'en'

  app.unmount()
}

// ── CV-03: CameraSnapshotCard captures JPEG in memory only, zero localStorage, clears on clear & switch ──
{
  locale.value = 'en'
  calls = []
  const storageCallsBefore = (globalThis as any).__storageSetCalls.length

  const fakeB64 = '/9j/4AAQSkZJRgABAQEASABIAAD/2w=='
  let snapshotOutcome: any = {
    ok: true,
    task_id: 'cam-1',
    device: 'esp32-cam',
    format: 'jpeg',
    width: 640,
    height: 480,
    bytes: 4096,
    image_b64: fakeB64,
    ts_ms: 1700000000000,
  }
  handler = (path, method) => {
    if (path === '/api/v0/devices/esp32-cam/camera/snapshot' && method === 'POST') {
      return snapshotOutcome
    }
    return {}
  }

  const currentDevice = ref<any>({ device: 'esp32-cam', assistant_state: 'idle' })
  const currentGw = ref<any>({
    stable_id: 'esp32-cam',
    model: 'chd-esp32s3-box-lcd35',
    online: true,
    capabilities: ['camera'],
  })

  const root = node('root')
  const app = renderer.createApp({
    components: { CameraSnapshotCard },
    setup() {
      return { currentDevice, currentGw }
    },
    template: '<CameraSnapshotCard :device="currentDevice" :gateway-device="currentGw" />',
  })
  app.mount(root)
  await flush()

  await button(root, t('cameraSnapshotBtn')).props.onClick()
  await flush()

  const postCall = calls.find((c) => c.path === '/api/v0/devices/esp32-cam/camera/snapshot' && c.method === 'POST')
  assert.ok(postCall)

  const img = all(root).find((n) => n.tag === 'img')
  assert.ok(img, 'preview <img> must render')
  assert.equal(img.props.src, `data:image/jpeg;base64,${fakeB64}`)
  assert.ok(text(root).includes('JPEG · 640×480'))
  assert.equal(
    (globalThis as any).__storageSetCalls.length,
    storageCallsBefore,
    'snapshot must NEVER write to localStorage',
  )

  // Clear preview removes <img>.
  await button(root, t('cameraClearPreview')).props.onClick()
  await flush()
  assert.equal(all(root).find((n) => n.tag === 'img'), undefined)

  // Capture again, then switch device -> snapshot clears automatically.
  await button(root, t('cameraSnapshotBtn')).props.onClick()
  await flush()
  assert.ok(all(root).find((n) => n.tag === 'img'))

  currentDevice.value = { device: 'esp32-cam-2', assistant_state: 'idle' }
  currentGw.value = { stable_id: 'esp32-cam-2', model: 'chd', online: false, capabilities: ['camera'] }
  await flush()
  assert.equal(all(root).find((n) => n.tag === 'img'), undefined, 'device switch must drop snapshot')
  assert.ok(button(root, t('cameraSnapshotBtn')).props.disabled, 'offline device must disable capture')
  assert.ok(text(root).includes(t('cameraOffline')))

  // Error path renders detail when online device returns 504.
  currentDevice.value = { device: 'esp32-cam', assistant_state: 'idle' }
  currentGw.value = { stable_id: 'esp32-cam', model: 'chd', online: true, capabilities: ['camera'] }
  await flush()
  snapshotOutcome = { status: 504, body: { error: 'camera capture timed out after 8000 ms', code: 'VISION_TIMEOUT' } }
  await button(root, t('cameraSnapshotBtn')).props.onClick()
  await flush()
  assert.ok(text(root).includes('8000 ms'))

  locale.value = 'zh'
  await flush()
  assert.ok(text(root).includes('摄像头抓拍预览'))
  locale.value = 'en'

  app.unmount()
}

// ── CV-05: CameraSnapshotCard drops stale response on mid-flight switch and unmount ──
{
  locale.value = 'en'
  calls = []
  const fakeB64Cam1 = '/9j/4AAQSkZJRgABAQEASABIAAD/cam1=='
  const fakeB64Cam2 = '/9j/4AAQSkZJRgABAQEASABIAAD/cam2=='
  let resolveCam1!: (val: any) => void
  let cam1Signal: AbortSignal | undefined
  handler = (path, method, _body, init) => {
    if (path === '/api/v0/devices/esp32-cam-1/camera/snapshot' && method === 'POST') {
      cam1Signal = init?.signal
      // Intentionally resolve even after abort to verify sequence/device guard drops stale payload too.
      return new Promise((resolve) => {
        resolveCam1 = resolve
      })
    }
    if (path === '/api/v0/devices/esp32-cam-2/camera/snapshot' && method === 'POST') {
      return {
        ok: true,
        task_id: 'cam-2',
        device: 'esp32-cam-2',
        format: 'jpeg',
        width: 320,
        height: 240,
        bytes: 1024,
        image_b64: fakeB64Cam2,
        ts_ms: 1700000001000,
      }
    }
    return {}
  }

  const currentDevice = ref<any>({ device: 'esp32-cam-1', assistant_state: 'idle' })
  const currentGw = ref<any>({
    stable_id: 'esp32-cam-1',
    model: 'chd-esp32s3-box-lcd35',
    online: true,
    capabilities: ['camera'],
  })

  const root = node('root')
  const app = renderer.createApp({
    components: { CameraSnapshotCard },
    setup() {
      return { currentDevice, currentGw }
    },
    template: '<CameraSnapshotCard :device="currentDevice" :gateway-device="currentGw" />',
  })
  app.mount(root)
  await flush()

  // Start in-flight capture on esp32-cam-1, then switch device to esp32-cam-2 before resolving.
  const capturePromise = button(root, t('cameraSnapshotBtn')).props.onClick()
  await flush()
  assert.ok(cam1Signal, 'snapshot request must attach AbortSignal')
  assert.equal(cam1Signal.aborted, false)

  currentDevice.value = { device: 'esp32-cam-2', assistant_state: 'idle' }
  currentGw.value = {
    stable_id: 'esp32-cam-2',
    model: 'chd-esp32s3-box-lcd35',
    online: true,
    capabilities: ['camera'],
  }
  await flush()
  assert.equal(cam1Signal.aborted, true, 'device switch must abort in-flight request')
  assert.equal(
    button(root, t('cameraSnapshotBtn')).props.disabled,
    false,
    'capturing state must reset on device switch',
  )

  // Late resolution of cam-1 must NOT render onto cam-2.
  resolveCam1({
    ok: true,
    task_id: 'cam-1',
    device: 'esp32-cam-1',
    format: 'jpeg',
    width: 640,
    height: 480,
    bytes: 4096,
    image_b64: fakeB64Cam1,
    ts_ms: 1700000000000,
  })
  await capturePromise
  await flush()
  assert.equal(all(root).find((n) => n.tag === 'img'), undefined, 'stale cam-1 snapshot must be dropped')

  // Capture on cam-2 succeeds cleanly.
  await button(root, t('cameraSnapshotBtn')).props.onClick()
  await flush()
  const cam2Img = all(root).find((n) => n.tag === 'img')
  assert.ok(cam2Img)
  assert.equal(cam2Img.props.src, `data:image/jpeg;base64,${fakeB64Cam2}`)

  // Mid-flight unmount aborts request and drops late resolution.
  let resolveCam2Unmount!: (val: any) => void
  let unmountSignal: AbortSignal | undefined
  handler = (path, method, _body, init) => {
    if (path === '/api/v0/devices/esp32-cam-2/camera/snapshot' && method === 'POST') {
      unmountSignal = init?.signal
      return new Promise((resolve) => {
        resolveCam2Unmount = resolve
      })
    }
    return {}
  }
  const unmountCapture = button(root, t('cameraSnapshotBtn')).props.onClick()
  await flush()
  assert.ok(unmountSignal)
  assert.equal(unmountSignal.aborted, false)

  app.unmount()
  await flush()
  assert.equal(unmountSignal.aborted, true, 'unmount must abort in-flight request')

  resolveCam2Unmount({
    ok: true,
    task_id: 'cam-2-late',
    device: 'esp32-cam-2',
    format: 'jpeg',
    width: 640,
    height: 480,
    bytes: 4096,
    image_b64: fakeB64Cam2,
    ts_ms: 1700000002000,
  })
  await unmountCapture
  await flush()
  assert.equal(all(root).find((n) => n.tag === 'img'), undefined, 'unmounted component must not render stale snapshot')
}

console.log('Camera & Vision Web regression suite (CV-01..CV-05) passed')
