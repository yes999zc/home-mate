<script setup lang="ts">
/**
 * Contract v0.36: console-driven silent upgrade card, capability-gated.
 *
 * - devices declaring `ota_self_install`: channel check/fetch, local upload
 *   ("soft-router mode"), apply, and live progress (下载中 → 校验中 →
 *   安装重启中 → 已上线). "done" is the core's readback-derived verdict —
 *   the gateway never sends a done frame.
 * - Android devices WITHOUT the capability: fallback card only (the core
 *   refuses to push a silent upgrade to them).
 * - anything else: the card renders nothing (parent mounts it unconditionally;
 *   gating lives here, next to the capability it reads).
 */
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import {
  applyDeviceOta,
  checkOtaChannel,
  fetchOtaChannel,
  getDeviceOtaStatus,
  getOtaChannel,
  isAndroidLike,
  otaInFlight,
  putOtaChannel,
  uploadOtaArtifact,
  type GatewayDevice,
  type ModeDevice,
  type OtaArtifact,
  type OtaChannelManifest,
  type OtaStatus,
} from '../../api'
import { t } from '../../i18n'
import { formatBytes } from '../../format'
import { useSave } from '../../hooks/useSave'
import Panel from '../Panel.vue'
import Pill from '../Pill.vue'

const props = defineProps<{
  device: ModeDevice | null
  gatewayDevice: GatewayDevice | null
}>()

const { busy, message, tone, run } = useSave()

/**
 * Transient-failure path (Android resume contract): a failed stage keeps the
 * card's 「重试」 action visible while the target artifact is still cached.
 * Retry = user-initiated re-apply of the SAME artifact (same sha256 and
 * version_code, freshly issued one-time URL - tokens are single-use), which
 * is exactly what lets the gateway's Range-resume sidecar engage.
 */
const retryable = computed(
  () =>
    status.value?.state === 'failed' &&
    Boolean(status.value.target_sha256) &&
    artifacts.value.some((a) => a.artifact_id === status.value?.target_sha256),
)

function retry() {
  const s = status.value
  if (!s?.target_sha256) return
  selectedSha.value = s.target_sha256
  if (s.target_version_code != null) versionCodeInput.value = s.target_version_code
  apply()
}

const capable = computed(() =>
  Boolean(props.gatewayDevice?.capabilities?.includes('ota_self_install')),
)
const androidLike = computed(() => isAndroidLike(props.gatewayDevice))
/** Full card = capable; fallback = Android without the capability; else hidden. */
const visible = computed(() => capable.value || androidLike.value)

const deviceId = computed(() => props.gatewayDevice?.stable_id ?? props.device?.device ?? null)
const online = computed(() => props.gatewayDevice?.online ?? false)

// ── channel + artifacts ──────────────────────────────────────────────────────
const channelUrlInput = ref('')
const channelUrlSaved = ref<string | null>(null)
const artifacts = ref<OtaArtifact[]>([])
const selectedSha = ref('')
const versionCodeInput = ref<number | null>(null)
const channelManifest = ref<OtaChannelManifest | null>(null)
const dragOver = ref(false)

const selectedArtifact = computed(() =>
  artifacts.value.find((a) => a.artifact_id === selectedSha.value) ?? null,
)
const needsVersionCode = computed(
  () => selectedArtifact.value != null && selectedArtifact.value.version_code == null,
)

async function refreshChannel(): Promise<void> {
  const state = await getOtaChannel()
  channelUrlSaved.value = state.channel_url
  if (!channelUrlInput.value) channelUrlInput.value = state.channel_url ?? ''
  artifacts.value = state.artifacts
  if (selectedSha.value && !selectedArtifact.value) selectedSha.value = ''
}

function sha8(sha: string): string {
  return sha.slice(0, 8)
}

function artifactLabel(a: OtaArtifact): string {
  const vc = a.version_code != null ? t('otaArtifactsVersionCode', { version: a.version_code }) : t('otaArtifactsNoVersionCode')
  const source = a.source === 'channel' ? t('otaArtifactsSourceChannel') : t('otaArtifactsSourceUpload')
  return `${sha8(a.sha256)} · ${vc} · ${formatBytes(a.size)} · ${source}`
}

function saveChannel() {
  void run(async () => {
    const url = channelUrlInput.value.trim()
    await putOtaChannel(url === '' ? null : url)
    await refreshChannel()
    return url === '' ? t('otaChannelCleared') : t('otaChannelSaved')
  })
}

function checkChannel() {
  void run(async () => {
    const m = await checkOtaChannel(channelUrlInput.value.trim() || undefined)
    channelManifest.value = m
    return t('otaChannelChecked', {
      version: m.version,
      version_code: m.version_code,
      size: formatBytes(m.size),
    })
  })
}

function fetchChannel() {
  void run(async () => {
    const a = await fetchOtaChannel(channelUrlInput.value.trim() || undefined)
    await refreshChannel()
    selectedSha.value = a.artifact_id
    versionCodeInput.value = null
    return t('otaChannelFetched', { version_code: a.version_code ?? 0, sha8: sha8(a.sha256) })
  })
}

function onPickFile(ev: Event) {
  const input = ev.target as HTMLInputElement | null
  const file = input?.files?.[0]
  if (file) void uploadFile(file)
  if (input) input.value = ''
}

function onDrop(ev: DragEvent) {
  dragOver.value = false
  const file = ev.dataTransfer?.files?.[0]
  if (file) void uploadFile(file)
}

function uploadFile(file: File) {
  void run(async () => {
    const a = await uploadOtaArtifact(file)
    await refreshChannel()
    selectedSha.value = a.artifact_id
    versionCodeInput.value = null
    return t('otaUploadDone', { sha8: sha8(a.sha256), size: formatBytes(a.size) })
  })
}

// ── per-device apply + live status ───────────────────────────────────────────
const status = ref<OtaStatus | null>(null)
let pollTimer: ReturnType<typeof setInterval> | null = null

function clearPoll(): void {
  if (pollTimer) {
    clearInterval(pollTimer)
    pollTimer = null
  }
}

async function refreshStatus(): Promise<void> {
  const id = deviceId.value
  if (!id) return
  const next = await getDeviceOtaStatus(id)
  if (deviceId.value !== id) return
  status.value = next
  schedulePoll()
}

function schedulePoll(): void {
  clearPoll()
  if (status.value && otaInFlight(status.value.state) && deviceId.value) {
    pollTimer = setInterval(() => void refreshStatus().catch(() => {}), 2000)
  }
}

watch(deviceId, () => {
  clearPoll()
  status.value = null
  void refreshStatus().catch(() => {})
})

function stateLabel(state: OtaStatus['state']): string {
  const map: Record<string, string> = {
    idle: t('otaStateIdle'),
    preparing: t('otaStatePreparing'),
    pushing: t('otaStatePushing'),
    device_downloading: t('otaStateDownloading'),
    device_verifying: t('otaStateVerifying'),
    device_installing: t('otaStateInstalling'),
    awaiting_reboot: t('otaStateAwaitingReboot'),
    done: t('otaStateDone'),
    failed: t('otaStateFailed'),
  }
  return map[state] ?? state
}

/** The four visible milestones of the loop, in contract order. */
const stageSteps = computed(() => {
  const s = status.value
  const reached = (step: number): boolean => {
    if (!s) return false
    const order: Record<string, number> = {
      idle: 0, preparing: 1, pushing: 1,
      device_downloading: 2, device_verifying: 3,
      device_installing: 4, awaiting_reboot: 4,
      done: 5, failed: -1,
    }
    return (order[s.state] ?? 0) >= step && s.state !== 'failed'
  }
  return [
    { label: t('otaStateDownloading'), active: reached(2) },
    { label: t('otaStateVerifying'), active: reached(3) },
    { label: t('otaStateInstalling'), active: reached(4) },
    { label: t('otaStateDone'), active: reached(5) },
  ]
})

function apply() {
  const id = deviceId.value
  if (!selectedSha.value) {
    void run(async () => {
      throw new Error(t('otaApplyNeedArtifact'))
    })
    return
  }
  if (needsVersionCode.value && !(Number(versionCodeInput.value) >= 1)) {
    void run(async () => {
      throw new Error(t('otaApplyNeedVersionCode'))
    })
    return
  }
  void run(async () => {
    await applyDeviceOta(id ?? '', {
      artifact_id: selectedSha.value,
      version_code: versionCodeInput.value ?? undefined,
    })
    await refreshStatus()
    return t('otaApplyDone')
  })
}

onMounted(() => {
  void refreshChannel().catch(() => {})
  void refreshStatus().catch(() => {})
})

onUnmounted(() => {
  clearPoll()
})
</script>

<template>
  <Panel
    v-if="visible"
    icon="reload"
    apply="immediate"
    :title="t('otaCardTitle')"
    :hint="capable ? t('otaCardHint') : t('otaFallbackHint')"
  >
    <template #actions>
      <Pill :tone="capable ? 'ok' : 'neutral'" size="sm">ota_self_install</Pill>
    </template>

    <!-- Android device WITHOUT the capability: fallback only. The core never
         issues a one-time URL for it, so the honest UI names the gap. -->
    <div v-if="!capable" class="ota">
      <p class="ota__note">{{ t('otaFallbackHint') }}</p>
      <template v-if="artifacts.length">
        <h3 class="ota__subtitle">{{ t('otaFallbackTitle') }}</h3>
        <ul class="ota__artifacts">
          <li v-for="a in artifacts" :key="a.artifact_id" class="ota__artifact mono">
            <span>{{ a.version ?? sha8(a.sha256) }}</span>
            <span class="ota__meta">{{ t('otaShaLabel') }}: {{ a.sha256 }} · {{ t('otaSizeLabel') }}: {{ formatBytes(a.size) }}</span>
          </li>
        </ul>
      </template>
      <p v-else class="ota__note">{{ t('otaFallbackNone') }}</p>
    </div>

    <!-- Capable device: channel, upload, apply, live progress. -->
    <div v-else class="ota">
      <div
        class="ota__drop"
        :class="{ 'ota__drop--over': dragOver }"
        @dragover.prevent="dragOver = true"
        @dragleave="dragOver = false"
        @drop.prevent="onDrop"
      >
        <span class="ota__subtitle">{{ t('otaUploadTitle') }}</span>
        <span class="ota__hint">{{ t('otaUploadHint') }}</span>
        <div class="ota__row">
          <label class="ota__field">
            <span class="ota__label">{{ t('otaUploadFileLabel') }}</span>
            <input type="file" accept=".apk,application/vnd.android.package-archive" :disabled="busy" @change="onPickFile" />
          </label>
        </div>
      </div>

      <h3 class="ota__subtitle">{{ t('otaChannelTitle') }}</h3>
      <p class="ota__hint">{{ t('otaChannelHint') }}</p>
      <div class="ota__row">
        <label class="ota__field ota__field--grow">
          <span class="ota__label">{{ t('otaChannelUrlLabel') }}</span>
          <input
            v-model="channelUrlInput"
            type="url"
            :placeholder="t('otaChannelUrlPlaceholder')"
            class="ota__input mono"
            :disabled="busy"
          />
        </label>
        <button type="button" class="btn" :disabled="busy" @click="saveChannel">{{ t('otaChannelSave') }}</button>
        <button type="button" class="btn" :disabled="busy" @click="checkChannel">{{ t('otaChannelCheck') }}</button>
        <button type="button" class="btn" :disabled="busy" @click="fetchChannel">{{ t('otaChannelFetch') }}</button>
      </div>

      <h3 class="ota__subtitle">{{ t('otaArtifactsTitle') }}</h3>
      <p v-if="!artifacts.length" class="ota__note">{{ t('otaArtifactsEmpty') }}</p>
      <ul v-else class="ota__artifacts">
        <li v-for="a in artifacts" :key="a.artifact_id" class="ota__artifact">
          <label class="ota__artifact-row">
            <input v-model="selectedSha" type="radio" name="ota-artifact" :value="a.artifact_id" :disabled="busy" />
            <span class="mono">{{ artifactLabel(a) }}</span>
          </label>
        </li>
      </ul>

      <div v-if="selectedArtifact" class="ota__row">
        <label v-if="needsVersionCode" class="ota__field">
          <span class="ota__label">{{ t('otaVersionCodeLabel') }}</span>
          <input
            v-model.number="versionCodeInput"
            type="number"
            min="1"
            step="1"
            class="ota__input mono"
            :disabled="busy"
          />
        </label>
        <button type="button" class="btn" :disabled="busy || !online" @click="apply">
          {{ t('otaApply') }}
        </button>
        <span v-if="status && status.target_version_code" class="ota__meta mono">
          {{ t('otaCurrentTarget', { version: status.target_version_code, sha8: sha8(status.target_sha256 ?? '') }) }}
        </span>
      </div>

      <h3 class="ota__subtitle">{{ t('otaLiveTitle') }}</h3>
      <div v-if="status && status.state !== 'idle'" class="ota__live">
        <Pill
          :tone="status.state === 'failed' ? 'danger' : status.state === 'done' ? 'ok' : 'neutral'"
          size="sm"
        >
          {{ stateLabel(status.state) }}
        </Pill>
        <ol class="ota__steps">
          <li
            v-for="(step, i) in stageSteps"
            :key="i"
            class="ota__step"
            :class="{ 'ota__step--active': step.active }"
          >
            {{ step.label }}
          </li>
        </ol>
        <span v-if="status.percent != null && otaInFlight(status.state)" class="ota__meta mono">
          {{ t('otaLivePercent', { percent: status.percent }) }}
        </span>
        <span v-if="status.version_code != null" class="ota__meta mono">
          {{ t('otaLastReported', { version: status.version_code }) }}
        </span>
        <p v-if="status.state === 'failed'" class="ota__result ota__result--error">
          {{ t('otaLiveFailed', { reason: status.error ?? '' }) }}
        </p>
        <p v-else-if="status.state === 'done'" class="ota__result">{{ t('otaLiveDone') }}</p>
        <button
          v-if="status.state === 'failed' && retryable"
          type="button"
          class="btn"
          :disabled="busy || !online"
          @click="retry"
        >
          {{ t('otaRetry') }}
        </button>
      </div>
      <p v-else class="ota__note">{{ t('otaLiveIdleHint') }}</p>
    </div>

    <p v-if="message" class="ota__result" :class="{ 'ota__result--error': tone === 'error' }">
      {{ message }}
    </p>
  </Panel>
</template>

<style scoped>
.ota {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.ota__drop {
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
  border: 1px dashed var(--line-strong);
  border-radius: var(--r-sm);
  padding: var(--sp-2);
}

.ota__drop--over {
  border-color: var(--accent, var(--ink));
}

.ota__subtitle {
  font-size: var(--fs-sm);
  font-weight: 650;
}

.ota__hint {
  font-size: var(--fs-xs);
  color: var(--muted);
}

.ota__note {
  margin: 0;
  font-size: var(--fs-sm);
  color: var(--muted);
}

.ota__row {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-end;
  gap: var(--sp-2);
}

.ota__field {
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
  font-size: var(--fs-sm);
}

.ota__field--grow {
  flex: 1 1 260px;
}

.ota__label {
  color: var(--muted);
  font-size: var(--fs-xs);
}

.ota__input {
  border: 1px solid var(--line-strong);
  background: var(--surface-2);
  color: var(--ink);
  border-radius: var(--r-sm);
  padding: 0.3rem var(--sp-2);
  font-size: var(--fs-sm);
}

.ota__artifacts {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
}

.ota__artifact {
  font-size: var(--fs-xs);
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.ota__artifact-row {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  font-size: var(--fs-xs);
}

.ota__meta {
  font-size: var(--fs-xs);
  color: var(--muted);
}

.ota__live {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--sp-2);
}

.ota__steps {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-wrap: wrap;
  gap: var(--sp-1);
}

.ota__step {
  font-size: var(--fs-xs);
  color: var(--muted);
}

.ota__step::after {
  content: '→';
  margin-left: var(--sp-1);
}

.ota__step:last-child::after {
  content: '';
}

.ota__step--active {
  color: var(--ink);
  font-weight: 650;
}

.ota__result {
  font-size: var(--fs-sm);
  color: var(--muted);
}

.ota__result--error {
  color: var(--danger, var(--led-error, #aa0000));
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
</style>
