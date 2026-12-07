<script setup lang="ts">
/**
 * On-demand device camera snapshot preview (`POST /api/v0/devices/{id}/camera/snapshot`).
 *
 * Security & privacy invariant:
 * - Captured JPEG Base64 is held ONLY in ephemeral component `ref` state.
 * - Cleared immediately on user Clear, device switch, or component unmount.
 * - Never persisted to `localStorage`, `sessionStorage`, `indexedDB`, or disk.
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import {
  isAbort,
  snapshotDeviceCamera,
  type CameraSnapshotResult,
  type GatewayDevice,
  type ModeDevice,
} from '../../api'
import { errorDetail, formatBytes, formatDateTime } from '../../format'
import { t } from '../../i18n'
import Panel from '../Panel.vue'
import Pill from '../Pill.vue'
import AppIcon from '../AppIcon.vue'

const props = defineProps<{
  device: ModeDevice | null
  gatewayDevice: GatewayDevice | null
}>()

const snapshot = ref<CameraSnapshotResult | null>(null)
const capturing = ref(false)
const errorMsg = ref('')

let requestSeq = 0
let activeController: AbortController | null = null
let unmounted = false

const deviceId = computed(() => props.gatewayDevice?.stable_id ?? props.device?.device ?? null)
const online = computed(() => props.gatewayDevice?.online ?? false)
const canCapture = computed(() => Boolean(deviceId.value) && online.value && !capturing.value)

function abortInFlight(): void {
  requestSeq += 1
  if (activeController) {
    activeController.abort()
    activeController = null
  }
}

watch(deviceId, () => {
  abortInFlight()
  capturing.value = false
  snapshot.value = null
  errorMsg.value = ''
})

onBeforeUnmount(() => {
  unmounted = true
  abortInFlight()
  capturing.value = false
  snapshot.value = null
  errorMsg.value = ''
})

function clearPreview(): void {
  snapshot.value = null
  errorMsg.value = ''
}

async function capture(): Promise<void> {
  const id = deviceId.value
  if (!id || !online.value || capturing.value || unmounted) return
  abortInFlight()
  const seq = requestSeq
  const controller = new AbortController()
  activeController = controller
  capturing.value = true
  errorMsg.value = ''
  try {
    const result = await snapshotDeviceCamera(id, {}, { signal: controller.signal })
    if (unmounted || seq !== requestSeq || deviceId.value !== id) return
    snapshot.value = result
  } catch (err) {
    if (unmounted || seq !== requestSeq || deviceId.value !== id) return
    if (isAbort(err) || (err instanceof Error && err.name === 'AbortError')) return
    errorMsg.value = errorDetail(err)
  } finally {
    if (activeController === controller) activeController = null
    if (!unmounted && seq === requestSeq) {
      capturing.value = false
    }
  }
}

const metaLine = computed(() => {
  const s = snapshot.value
  if (!s) return ''
  return t('cameraMetaLine', {
    format: s.format.toUpperCase(),
    width: s.width,
    height: s.height,
    bytes: formatBytes(s.bytes),
    time: s.ts_ms ? formatDateTime(s.ts_ms) : '—',
  })
})
</script>

<template>
  <Panel icon="camera" apply="immediate" :title="t('cameraCardTitle')" :hint="t('cameraCardHint')">
    <template #actions>
      <Pill :tone="online ? 'ok' : 'neutral'" size="sm">
        {{ online ? t('cameraReadyBadge') : t('offline') }}
      </Pill>
    </template>

    <div class="cam">
      <div class="cam__actions">
        <button type="button" class="btn btn--primary" :disabled="!canCapture" @click="capture">
          <AppIcon name="camera" :size="14" />
          {{ capturing ? t('cameraCapturing') : t('cameraSnapshotBtn') }}
        </button>
        <button
          v-if="snapshot"
          type="button"
          class="btn"
          :disabled="capturing"
          @click="clearPreview"
        >
          <AppIcon name="close" :size="14" /> {{ t('cameraClearPreview') }}
        </button>
      </div>

      <p v-if="!online" class="cam__note">{{ t('cameraOffline') }}</p>
      <p v-if="errorMsg" class="cam__error">{{ errorMsg }}</p>

      <div
        v-if="snapshot && snapshot.format === 'jpeg' && snapshot.image_b64"
        class="cam__preview"
      >
        <img
          :src="`data:image/jpeg;base64,${snapshot.image_b64}`"
          :alt="t('cameraPreviewAlt')"
          class="cam__img"
        />
        <span class="cam__meta mono">{{ metaLine }}</span>
      </div>

      <p class="cam__note">{{ t('cameraMemoryOnlyNote') }}</p>
    </div>
  </Panel>
</template>

<style scoped>
.cam {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.cam__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.cam__preview {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--sp-1);
}

.cam__img {
  max-width: min(100%, 480px);
  border-radius: var(--r-sm);
  border: 1px solid var(--line-strong);
  background: #000;
  object-fit: contain;
}

.cam__meta {
  font-size: var(--fs-xs);
  color: var(--muted);
}

.cam__note {
  margin: 0;
  font-size: var(--fs-xs);
  color: var(--muted);
}

.cam__error {
  margin: 0;
  font-size: var(--fs-sm);
  color: var(--danger);
}
</style>
