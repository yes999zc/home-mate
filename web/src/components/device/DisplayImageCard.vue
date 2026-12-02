<script setup lang="ts">
/**
 * Capability-gated screen-cast preview (`display_image`) control for smart
 * display gateways (e.g. ESP32-S3-BOX 3.5" / CubeBox 240x240).
 *
 * Calls `POST /api/v0/devices/{id}/display-image` and
 * `DELETE /api/v0/devices/{id}/display-image`.
 */
import { computed, ref } from 'vue'
import {
  dismissDeviceImage,
  displayDeviceImage,
  type GatewayDevice,
  type ModeDevice,
} from '../../api'
import { t } from '../../i18n'
import { useSave } from '../../hooks/useSave'
import Panel from '../Panel.vue'
import Pill from '../Pill.vue'
import AppIcon from '../AppIcon.vue'

const MAX_BYTES = 512 * 1024

const props = defineProps<{
  device: ModeDevice | null
  gatewayDevice: GatewayDevice | null
}>()

const { busy, message, tone, run } = useSave()

const durationMs = ref(8000)
const selectedName = ref('')
const selectedB64 = ref('')
const selectedFormat = ref<'png' | 'jpeg' | undefined>(undefined)
const previewUrl = ref('')
const localError = ref('')

const deviceId = computed(() => props.gatewayDevice?.stable_id ?? props.device?.device ?? null)
const online = computed(() => props.gatewayDevice?.online ?? false)
const canAct = computed(() => Boolean(deviceId.value) && online.value)

function arrayBufferToBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf)
  let binary = ''
  const chunk = 0x8000
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk))
  }
  return btoa(binary)
}

function onFileChange(ev: Event) {
  localError.value = ''
  const input = ev.target as HTMLInputElement | null
  const file = input?.files?.[0]
  if (!file) {
    selectedName.value = ''
    selectedB64.value = ''
    selectedFormat.value = undefined
    previewUrl.value = ''
    return
  }
  if (file.size > MAX_BYTES) {
    localError.value = t('displayImageTooLarge')
    selectedName.value = ''
    selectedB64.value = ''
    selectedFormat.value = undefined
    previewUrl.value = ''
    return
  }
  selectedName.value = file.name
  selectedFormat.value = file.type === 'image/png' ? 'png' : file.type === 'image/jpeg' ? 'jpeg' : undefined
  const reader = new FileReader()
  reader.onload = () => {
    if (reader.result instanceof ArrayBuffer) {
      selectedB64.value = arrayBufferToBase64(reader.result)
      const mime = file.type || 'image/png'
      previewUrl.value = `data:${mime};base64,${selectedB64.value}`
    }
  }
  reader.readAsArrayBuffer(file)
}

function clampedDuration(): number {
  const n = Math.round(Number(durationMs.value) || 8000)
  return Math.max(500, Math.min(60000, n))
}

function sendSelected() {
  localError.value = ''
  const id = deviceId.value
  if (!id || !online.value) {
    localError.value = t('displayImageOffline')
    return
  }
  if (!selectedB64.value) {
    localError.value = t('displayImageNeedFile')
    return
  }
  const dur = clampedDuration()
  durationMs.value = dur
  void run(async () => {
    const r = await displayDeviceImage(id, {
      image_b64: selectedB64.value,
      format: selectedFormat.value,
      duration_ms: dur,
    })
    return t('displayImageSent', {
      format: r.format.toUpperCase(),
      width: r.width,
      height: r.height,
      bytes: r.bytes,
      duration: r.duration_ms,
    })
  })
}

function buildTestCardPngBase64(): string {
  const canvas = document.createElement('canvas')
  canvas.width = 240
  canvas.height = 160
  const ctx = canvas.getContext('2d')
  if (ctx) {
    ctx.fillStyle = '#f2eee1'
    ctx.fillRect(0, 0, 240, 160)
    ctx.strokeStyle = '#202b2d'
    ctx.lineWidth = 4
    ctx.strokeRect(8, 8, 224, 144)
    ctx.fillStyle = '#202b2d'
    ctx.font = 'bold 20px sans-serif'
    ctx.textAlign = 'center'
    ctx.fillText('HOME MATE', 120, 68)
    ctx.font = '14px monospace'
    ctx.fillStyle = '#5a6668'
    ctx.fillText('DISPLAY TEST OK', 120, 102)
  }
  const dataUrl = canvas.toDataURL('image/png')
  return dataUrl.split(',')[1] ?? ''
}

function sendTestCard() {
  localError.value = ''
  const id = deviceId.value
  if (!id || !online.value) {
    localError.value = t('displayImageOffline')
    return
  }
  const b64 = buildTestCardPngBase64()
  const dur = clampedDuration()
  durationMs.value = dur
  void run(async () => {
    const r = await displayDeviceImage(id, {
      image_b64: b64,
      format: 'png',
      duration_ms: dur,
    })
    return t('displayImageSent', {
      format: r.format.toUpperCase(),
      width: r.width,
      height: r.height,
      bytes: r.bytes,
      duration: r.duration_ms,
    })
  })
}

function dismiss() {
  localError.value = ''
  const id = deviceId.value
  if (!id || !online.value) {
    localError.value = t('displayImageOffline')
    return
  }
  void run(async () => {
    await dismissDeviceImage(id)
    return t('displayImageDismissed')
  })
}
</script>

<template>
  <Panel icon="themeAuto" apply="immediate" :title="t('displayImageTitle')" :hint="t('displayImageHint')">
    <template #actions>
      <Pill :tone="online ? 'ok' : 'neutral'" size="sm">display_image</Pill>
    </template>

    <div class="dimg">
      <div class="dimg__row">
        <label class="dimg__field">
          <span class="dimg__label">{{ t('displayImageFileLabel') }}</span>
          <input
            type="file"
            accept="image/png,image/jpeg"
            :disabled="busy || !canAct"
            @change="onFileChange"
          />
        </label>
        <label class="dimg__field dimg__field--dur">
          <span class="dimg__label">{{ t('displayImageDurationLabel') }}</span>
          <input
            v-model.number="durationMs"
            type="number"
            min="500"
            max="60000"
            step="500"
            class="dimg__input mono"
            :disabled="busy || !canAct"
          />
        </label>
      </div>

      <div v-if="previewUrl" class="dimg__preview">
        <img :src="previewUrl" :alt="selectedName" class="dimg__thumb" />
        <span class="mono dimg__name">{{ selectedName }}</span>
      </div>

      <div class="dimg__actions">
        <button
          type="button"
          class="btn"
          :disabled="busy || !canAct || !selectedB64"
          @click="sendSelected"
        >
          <AppIcon name="arrowUpRight" :size="14" /> {{ t('displayImageSend') }}
        </button>
        <button
          type="button"
          class="btn"
          :disabled="busy || !canAct"
          @click="sendTestCard"
        >
          <AppIcon name="play" :size="14" /> {{ t('displayImageTest') }}
        </button>
        <button
          type="button"
          class="btn"
          :disabled="busy || !canAct"
          @click="dismiss"
        >
          <AppIcon name="close" :size="14" /> {{ t('displayImageDismiss') }}
        </button>
      </div>

      <p v-if="localError" class="dimg__result dimg__result--error">{{ localError }}</p>
      <p v-else-if="message" class="dimg__result" :class="{ 'dimg__result--error': tone === 'error' }">
        {{ message }}
      </p>
    </div>
  </Panel>
</template>

<style scoped>
.dimg {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.dimg__row {
  display: flex;
  flex-wrap: wrap;
  gap: var(--sp-3);
  align-items: flex-end;
}

.dimg__field {
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
  font-size: var(--fs-sm);
}

.dimg__field--dur {
  width: 140px;
}

.dimg__label {
  color: var(--muted);
  font-size: var(--fs-xs);
}

.dimg__input {
  border: 1px solid var(--line-strong);
  background: var(--surface-2);
  color: var(--ink);
  border-radius: var(--r-sm);
  padding: 0.3rem var(--sp-2);
  font-size: var(--fs-sm);
}

.dimg__preview {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

.dimg__thumb {
  max-width: 120px;
  max-height: 80px;
  border: 1px solid var(--line-strong);
  border-radius: var(--r-sm);
  object-fit: contain;
  background: #000;
}

.dimg__name {
  font-size: var(--fs-xs);
  color: var(--muted);
}

.dimg__actions {
  display: flex;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.btn {
  display: inline-flex;
  align-items: center;
  gap: var(--sp-1);
  border: 1px solid var(--line-strong);
  background: var(--surface-2);
  color: var(--ink);
  border-radius: var(--r-sm);
  padding: 0.3rem var(--sp-3);
  font-size: var(--fs-sm);
  cursor: pointer;
}

.btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.dimg__result {
  font-size: var(--fs-sm);
  color: var(--muted);
}

.dimg__result--error {
  color: var(--danger, var(--led-error, #aa0000));
}
</style>
