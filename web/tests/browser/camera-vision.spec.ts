import { test, expect } from './core-fixture'
import type { Page, Locator } from '@playwright/test'
import enServices from '../../src/i18n/en/services'
import zhServices from '../../src/i18n/zh/services'
import enDevices from '../../src/i18n/en/devices'
import zhDevices from '../../src/i18n/zh/devices'
import enShell from '../../src/i18n/en/shell'
import zhShell from '../../src/i18n/zh/shell'

function dict(projectName: string) {
  const en = projectName.startsWith('en')
  return {
    ...(en ? enServices : zhServices),
    ...(en ? enDevices : zhDevices),
    ...(en ? enShell : zhShell),
  }
}

function panelByTitle(page: Page, title: string): Locator {
  return page.locator('section.panel').filter({ has: page.getByRole('heading', { name: title, exact: true }) })
}

/** Valid minimal 64x48 Baseline JPEG (SOI + APP0 + SOF0 + DHT + SOS + EOI) so Chromium decodes naturalWidth > 0. */
function makeMinimalDecodableJpegB64(): string {
  // Construct a tiny valid 1x1 baseline JPEG (standard minimal JFIF)
  const bytes = Uint8Array.from([
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x48,
    0x00, 0x48, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x03, 0x02, 0x02, 0x03,
    0x03, 0x03, 0x03, 0x04, 0x03, 0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04, 0x05, 0x0a, 0x07,
    0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b, 0x0a, 0x0b, 0x0b, 0x0d, 0x0e, 0x12, 0x10, 0x0d,
    0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10, 0x11, 0x13, 0x14, 0x15, 0x15, 0x15, 0x0c, 0x0f,
    0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x01,
    0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04,
    0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03,
    0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00,
    0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32,
    0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72,
    0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35,
    0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55,
    0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
    0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94,
    0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2,
    0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9,
    0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6,
    0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xda,
    0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3f, 0x00, 0xfb, 0xd5, 0xdb, 0x20, 0xa8, 0xf1, 0x7e, 0xff,
    0xd9,
  ])
  return Buffer.from(bytes).toString('base64')
}

test('CV-E2E Vision config save/readback and ephemeral device camera snapshot preview', async ({ page, app }, info) => {
  const l = dict(info.project.name)
  const jpegB64 = makeMinimalDecodableJpegB64()

  // 1) Navigate to Services page and save Vision configuration against real hm-core.
  await page.getByRole('link', { name: l.navServices, exact: true }).click()
  const visionCard = panelByTitle(page, l.visionTitle)
  await expect(visionCard).toBeVisible()

  await visionCard.getByLabel(l.visionEnabled, { exact: true }).check()
  await visionCard.getByLabel(l.visionBaseUrl, { exact: true }).fill('http://192.168.1.50:11434/v1')
  await visionCard.getByLabel(l.visionModel, { exact: true }).fill('qwen2.5-vl')
  await visionCard.getByLabel(l.visionTimeout, { exact: true }).fill('15')
  await visionCard.getByLabel(l.visionApiKey, { exact: true }).fill('sk-browser-vision-secret')

  const putDone = page.waitForResponse(
    (r) => new URL(r.url()).pathname === '/api/v0/config/services/vision' && r.request().method() === 'PUT',
  )
  await visionCard.getByRole('button', { name: l.visionSave, exact: true }).click()
  expect((await putDone).status()).toBe(200)

  const readback = await app.api('/api/v0/config/services/vision')
  expect(readback.enabled).toBe(true)
  expect(readback.base_url).toBe('http://192.168.1.50:11434/v1')
  expect(readback.model).toBe('qwen2.5-vl')
  expect(readback.timeout_secs).toBe(15)
  expect(readback.api_key_set).toBe(true)
  expect(readback.ready).toBe(true)
  expect(JSON.stringify(readback)).not.toContain('sk-browser-vision-secret')

  // 2) Attach mock gateway advertising `camera` capability and responding to `camera_capture`.
  await app.attachMockGateway('esp32-cam-browser', {
    capabilities: ['audio_out', 'camera'],
    onFrame: (frame, send) => {
      if (frame.type === 'camera_capture') {
        send({
          type: 'camera_frame',
          task_id: frame.task_id,
          device: frame.device,
          format: 'jpeg',
          width: 1,
          height: 1,
          image_b64: jpegB64,
          error: null,
          ts_ms: Date.now(),
        })
      }
    },
  })

  // 3) Navigate to Devices page, verify Camera Ready badge, trigger snapshot, verify decodable <img>, then Clear.
  await page.getByRole('link', { name: l.navDevices, exact: true }).click()
  const listCard = panelByTitle(page, l.deviceListTitle)
  await expect(listCard).toBeVisible()
  await expect(listCard.getByText(l.cameraReadyBadge, { exact: true })).toBeVisible({ timeout: 10_000 })

  const camCard = panelByTitle(page, l.cameraCardTitle)
  await expect(camCard).toBeVisible()

  const snapResp = page.waitForResponse(
    (r) =>
      new URL(r.url()).pathname === '/api/v0/devices/esp32-cam-browser/camera/snapshot' &&
      r.request().method() === 'POST',
  )
  await camCard.getByRole('button', { name: l.cameraSnapshotBtn, exact: true }).click()
  expect((await snapResp).status()).toBe(200)

  const img = camCard.locator('img.cam__img')
  await expect(img).toBeVisible()
  await expect(img).toHaveJSProperty('complete', true)
  const natWidth = await img.evaluate((el: HTMLImageElement) => el.naturalWidth)
  expect(natWidth).toBeGreaterThan(0)

  // Verify zero snapshot data persisted in browser storage.
  const storageDump = await page.evaluate(() => JSON.stringify({ ls: localStorage, ss: sessionStorage }))
  expect(storageDump).not.toContain(jpegB64)
  expect(storageDump).not.toContain('data:image/jpeg')

  // Clear preview hides <img> immediately.
  await camCard.getByRole('button', { name: l.cameraClearPreview, exact: true }).click()
  await expect(img).toHaveCount(0)
})
