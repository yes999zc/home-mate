<script setup lang="ts">
/**
 * Built-in Sendspin v1 audio receiver card (Music Assistant 2.11+, open-cast-rx).
 * Opt-in and disabled by default; streams decoded PCM directly into the shared
 * media channel without HTTP loopback or double decoding.
 */
import { computed, ref, watch } from 'vue'
import {
  getDevices,
  getSendspin,
  getSendspinStatus,
  putSendspin,
  type SendspinPatch,
  type SendspinRuntime,
  type SendspinStatus,
} from '../../api'
import { t } from '../../i18n'
import { useSave } from '../../hooks/useSave'
import { useResource } from '../../hooks/useResource'
import { usePoll } from '../../hooks/usePoll'
import Panel from '../Panel.vue'
import ErrorNotice from '../ErrorNotice.vue'
import AppIcon from '../AppIcon.vue'
import Pill from '../Pill.vue'
import Toggle from '../Toggle.vue'
import TextInput from '../TextInput.vue'
import Select, { type SelectOption } from '../Select.vue'
import PasswordField from '../PasswordField.vue'
import NumberField from '../NumberField.vue'

const sendspin = useResource((signal) => getSendspin({ signal }), { timeoutMs: 6000, retries: 1 })
const liveStatus = useResource((signal) => getSendspinStatus({ signal }), {
  timeoutMs: 6000,
  retries: 0,
})
const devicesRes = useResource((signal) => getDevices({ signal }), { timeoutMs: 6000, retries: 0 })

usePoll(() => sendspin.load(), 15000)
usePoll(() => liveStatus.load(), 10000)
usePoll(() => devicesRes.load(), 15000)

interface Draft {
  enabled: boolean
  serverUrl: string
  friendlyName: string
  targetDevice: string
  unpairedAccess: boolean
  outputDelayMs: number
  psk: string
}

const draft = ref<Draft | null>(null)
const touched = ref(false)
const { busy, message, tone, run } = useSave()

function fromStatus(status: SendspinStatus): Draft {
  return {
    enabled: status.enabled,
    serverUrl: status.server_url ?? '',
    friendlyName: status.friendly_name ?? '',
    targetDevice: status.target_device ?? '',
    unpairedAccess: status.unpaired_access ?? true,
    outputDelayMs: status.output_delay_ms ?? 0,
    psk: '',
  }
}

watch(
  () => sendspin.data.value,
  (status) => {
    if (status && (draft.value === null || !touched.value)) {
      draft.value = fromStatus(status)
    }
  },
  { immediate: true },
)

const runtime = computed<SendspinRuntime | null>(
  () => liveStatus.data.value ?? sendspin.data.value?.runtime ?? null,
)

const onlineAudioGateways = computed(() => {
  const list = devicesRes.data.value?.gateway?.devices ?? []
  return list.filter(
    (d) => d.online && Array.isArray(d.capabilities) && d.capabilities.includes('audio_out'),
  )
})

const targetOptions = computed<SelectOption[]>(() => {
  const opts: SelectOption[] = [{ value: '', label: t('sendspinTargetDeviceAuto') }]
  const seen = new Set<string>([''])
  for (const dev of onlineAudioGateways.value) {
    if (!dev.stable_id || seen.has(dev.stable_id)) continue
    seen.add(dev.stable_id)
    const label = dev.model ? `${dev.stable_id} (${dev.model})` : dev.stable_id
    opts.push({ value: dev.stable_id, label })
  }
  const current = draft.value?.targetDevice.trim() ?? ''
  if (current && !seen.has(current)) {
    opts.push({ value: current, label: current })
  }
  return opts
})

const multiGatewayAmbiguous = computed(() => {
  if (draft.value?.targetDevice.trim()) return false
  const loopback = onlineAudioGateways.value.filter((d) => d.loopback === true)
  const remote = onlineAudioGateways.value.filter((d) => d.loopback !== true)
  return loopback.length > 1 || (loopback.length === 0 && remote.length >= 2)
})

const headerState = computed<{ label: string; tone: 'ok' | 'info' | 'warn' | 'neutral' }>(() => {
  if (!sendspin.data.value?.enabled) {
    return { label: t('sendspinStateOff'), tone: 'neutral' }
  }
  if (liveStatus.stale.value || sendspin.stale.value) {
    return { label: t('sendspinStateStale'), tone: 'warn' }
  }
  if (runtime.value?.connected) {
    return { label: t('sendspinStateConnected'), tone: 'ok' }
  }
  if (runtime.value && !runtime.value.running && runtime.value.last_error) {
    return { label: t('sendspinStateAttention'), tone: 'warn' }
  }
  return { label: t('sendspinStateRunning'), tone: 'info' }
})

const trackLabel = computed(() => {
  const title = runtime.value?.current_title?.trim() ?? ''
  const artist = runtime.value?.current_artist?.trim() ?? ''
  if (title && artist) return `${artist} — ${title}`
  return title || artist
})

function buildPatch(current: Draft): SendspinPatch {
  const pskTrimmed = current.psk.trim()
  const patch: SendspinPatch = {
    enabled: current.enabled,
    server_url: current.serverUrl.trim(),
    friendly_name: current.friendlyName.trim(),
    target_device: current.targetDevice.trim(),
    unpaired_access: current.unpairedAccess,
    output_delay_ms: current.outputDelayMs,
  }
  if (pskTrimmed) {
    patch.psk = pskTrimmed
  }
  return patch
}

async function save(): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  await run(async () => {
    const status = await putSendspin(buildPatch(current), { timeoutMs: 10000 })
    sendspin.data.value = status
    liveStatus.data.value = status.runtime
    draft.value = fromStatus(status)
    touched.value = false
  })
}

async function clearStoredPsk(): Promise<void> {
  if (!draft.value) return
  await run(async () => {
    const status = await putSendspin({ psk: '' }, { timeoutMs: 10000 })
    sendspin.data.value = status
    liveStatus.data.value = status.runtime
    if (draft.value) {
      draft.value.psk = ''
    }
  })
}

function reload(): void {
  void Promise.all([sendspin.load(), liveStatus.load(), devicesRes.load()]).then(() => {
    if (!sendspin.error.value && sendspin.data.value) {
      draft.value = fromStatus(sendspin.data.value)
      touched.value = false
    }
  })
}

function formatRttMs(rttUs: number): string {
  return (rttUs / 1000).toFixed(1)
}
</script>

<template>
  <Panel
    icon="outputs"
    apply="immediate"
    :title="t('sendspinTitle')"
    :hint="t('sendspinHint')"
    tone="default"
  >
    <template #actions>
      <Pill :tone="headerState.tone" size="sm">
        {{ headerState.label }}
      </Pill>
    </template>

    <ErrorNotice
      v-if="sendspin.error.value"
      :error="sendspin.error.value"
      compact
      @retry="sendspin.load()"
    />
    <div v-if="sendspin.stale.value" class="sendspin__warn" role="status" aria-live="polite">
      <Pill tone="warn" size="sm">{{ t('sendspinConfigStale') }}</Pill>
    </div>
    <div v-if="sendspin.loading.value && !draft" class="muted">{{ t('loading') }}</div>

    <form v-if="draft" class="sendspin__form" @submit.prevent="save">
      <div class="sendspin__switches">
        <Toggle
          v-model="draft.enabled"
          :label="t('sendspinEnabled')"
          :hint="t('sendspinEnabledHint')"
          @update:model-value="touched = true"
        />
        <Toggle
          v-model="draft.unpairedAccess"
          :label="t('sendspinUnpairedAccess')"
          :hint="t('sendspinUnpairedAccessHint')"
          @update:model-value="touched = true"
        />
      </div>

      <div class="sendspin__grid">
        <TextInput
          v-model="draft.serverUrl"
          :label="t('sendspinServerUrl')"
          :hint="t('sendspinServerUrlHint')"
          :placeholder="t('sendspinServerUrlPlaceholder')"
          wide
          mono
          @update:model-value="touched = true"
        />
        <TextInput
          v-model="draft.friendlyName"
          :label="t('sendspinFriendlyName')"
          :placeholder="t('sendspinFriendlyNamePlaceholder')"
          :maxlength="64"
          wide
          @update:model-value="touched = true"
        />
        <Select
          v-if="onlineAudioGateways.length > 0"
          v-model="draft.targetDevice"
          :label="t('sendspinTargetDevice')"
          :hint="t('sendspinTargetDeviceHint')"
          :options="targetOptions"
          @update:model-value="touched = true"
        />
        <TextInput
          v-else
          v-model="draft.targetDevice"
          :label="t('sendspinTargetDevice')"
          :hint="t('sendspinTargetDeviceHint')"
          :placeholder="t('sendspinTargetDevicePlaceholder')"
          :maxlength="64"
          wide
          mono
          @update:model-value="touched = true"
        />
        <NumberField
          v-model="draft.outputDelayMs"
          :label="t('sendspinOutputDelayMs')"
          :hint="t('sendspinOutputDelayHint')"
          :min="0"
          :max="5000"
          unit="ms"
          @update:model-value="touched = true"
        />
      </div>

      <div v-if="multiGatewayAmbiguous" class="sendspin__warn" role="status" aria-live="polite">
        <Pill tone="warn" size="sm">
          {{ t('sendspinMultiGatewayWarn', { n: onlineAudioGateways.length }) }}
        </Pill>
      </div>

      <ErrorNotice
        v-if="devicesRes.error.value"
        :error="devicesRes.error.value"
        compact
        @retry="devicesRes.load()"
      />

      <div class="sendspin__secret">
        <PasswordField
          v-model="draft.psk"
          :label="t('sendspinPsk')"
          :hint="t('sendspinPskHint')"
          :is-set="sendspin.data.value?.psk_set ?? false"
          :placeholder="sendspin.data.value?.psk_set ? t('musicSecretSet') : t('musicSecretUnset')"
          @update:model-value="touched = true"
        />
        <div v-if="sendspin.data.value?.psk_set" class="sendspin__secret-actions">
          <button
            type="button"
            class="btn btn--danger"
            :disabled="busy"
            @click="clearStoredPsk"
          >
            {{ t('sendspinPskClear') }}
          </button>
        </div>
      </div>

      <div class="sendspin__actions">
        <button type="submit" class="btn btn--primary" :disabled="busy">
          <AppIcon name="save" :size="13" /> {{ busy ? t('saving') : t('save') }}
        </button>
        <button type="button" class="btn" @click="reload">
          <AppIcon name="reload" :size="13" /> {{ t('reload') }}
        </button>
        <span
          v-if="message"
          role="status"
          aria-live="polite"
          class="sendspin__msg"
          :class="`sendspin__msg--${tone}`"
        >
          {{ message }}
        </span>
      </div>

      <div
        v-if="
          liveStatus.error.value ||
          (runtime && (sendspin.data.value?.enabled || runtime.last_error))
        "
        class="sendspin__runtime"
      >
        <p class="sendspin__section-title">{{ t('sendspinRuntimeTitle') }}</p>

        <ErrorNotice
          v-if="liveStatus.error.value"
          :error="liveStatus.error.value"
          compact
          @retry="liveStatus.load()"
        />

        <div v-if="runtime" class="sendspin__pills">
          <Pill v-if="liveStatus.stale.value" tone="warn" size="sm">
            {{ t('sendspinStatusStale') }}
          </Pill>
          <Pill
            :tone="
              liveStatus.stale.value
                ? 'warn'
                : runtime.connected
                  ? 'ok'
                  : runtime.running
                    ? 'info'
                    : runtime.last_error
                      ? 'warn'
                      : 'neutral'
            "
            size="sm"
          >
            {{
              runtime.connected
                ? t('sendspinStateConnected')
                : runtime.running
                  ? t('sendspinStateRunning')
                  : runtime.last_error
                    ? t('sendspinStateAttention')
                    : t('sendspinStateOff')
            }}
          </Pill>
          <Pill
            :tone="
              runtime.transport_state === 'PLAYING'
                ? 'ok'
                : runtime.transport_state === 'PAUSED'
                  ? 'warn'
                  : 'neutral'
            "
            size="sm"
            mono
          >
            {{ runtime.transport_state }}
          </Pill>
          <Pill v-if="runtime.volume_pct !== null" tone="neutral" size="sm" mono>
            {{ runtime.muted ? t('dlnaMuted') : t('dlnaVolume', { v: runtime.volume_pct }) }}
          </Pill>
          <Pill v-if="runtime.server_host" tone="neutral" size="sm" mono>
            {{ t('sendspinServerHost', { host: runtime.server_host }) }}
          </Pill>
          <Pill v-if="runtime.peer_name" tone="info" size="sm">
            {{ t('sendspinPeerName', { peer: runtime.peer_name }) }}
          </Pill>
          <Pill :tone="runtime.active_target ? 'ok' : 'warn'" size="sm" mono>
            {{
              runtime.active_target
                ? t('sendspinActiveTarget', { target: runtime.active_target })
                : t('sendspinNoTarget')
            }}
          </Pill>
        </div>

        <p v-if="runtime && trackLabel" class="sendspin__meta">{{ trackLabel }}</p>

        <p v-if="runtime?.time_sync" class="sendspin__meta mono">
          {{
            runtime.time_sync.synced
              ? t('sendspinTimeSyncOk', {
                  rtt: formatRttMs(runtime.time_sync.rtt_us),
                  unc: runtime.time_sync.uncertainty_us,
                  offset: runtime.time_sync.offset_us,
                })
              : t('sendspinTimeSyncPending')
          }}
        </p>

        <p v-if="runtime?.client_id" class="sendspin__id mono">
          {{ t('sendspinClientId', { id: runtime.client_id }) }}
        </p>

        <p v-if="runtime?.last_error" class="sendspin__error" role="status" aria-live="polite">
          {{ t('sendspinLastError', { detail: runtime.last_error }) }}
        </p>

        <p v-if="runtime && !runtime.scheduled_sync" class="sendspin__note">
          {{ t('sendspinDirectPlaybackNote') }}
        </p>
      </div>
    </form>
  </Panel>
</template>

<style scoped>
.sendspin__form {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.sendspin__switches {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.sendspin__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
  gap: var(--sp-3);
  align-items: start;
}

.sendspin__secret {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  padding: var(--sp-3);
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  background: var(--surface-2);
}

.sendspin__secret-actions {
  display: flex;
  justify-content: flex-start;
}

.sendspin__warn {
  display: flex;
  flex-wrap: wrap;
}

.sendspin__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.sendspin__runtime {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  padding-top: var(--sp-2);
  border-top: 1px solid var(--line);
}

.sendspin__section-title {
  font-size: var(--fs-sm);
  font-weight: 650;
  color: var(--ink-2);
}

.sendspin__pills {
  display: flex;
  align-items: center;
  gap: var(--sp-1);
  flex-wrap: wrap;
}

.sendspin__meta {
  font-size: var(--fs-sm);
  color: var(--ink-2);
}

.sendspin__id {
  font-size: var(--fs-xs);
  color: var(--muted);
  word-break: break-all;
}

.sendspin__error {
  font-size: var(--fs-sm);
  color: var(--danger);
}

.sendspin__note {
  font-size: var(--fs-xs);
  color: var(--muted);
}

.btn {
  border: 1px solid var(--line-strong);
  background: var(--surface-2);
  color: var(--ink);
  border-radius: var(--r-sm);
  padding: 0.24rem var(--sp-3);
  font-size: var(--fs-sm);
  cursor: pointer;
}

.btn--primary {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
}

.btn--danger {
  border-color: var(--danger);
  color: var(--danger);
}

.btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.sendspin__msg--ok {
  color: var(--ok);
  font-size: var(--fs-sm);
}

.sendspin__msg--error {
  color: var(--danger);
  font-size: var(--fs-sm);
}

.muted {
  color: var(--muted);
  font-size: var(--fs-sm);
}
</style>
