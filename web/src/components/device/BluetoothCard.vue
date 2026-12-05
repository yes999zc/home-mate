<script setup lang="ts">
/**
 * Capability-gated Bluetooth sink switch (`bluetooth_sink`).
 *
 * Only rendered for devices that advertise `bluetooth_sink` in Northbound v2
 * `capabilities`. Uses the exact same Core management endpoint and correlated
 * `BluetoothState` device receipt as voice control ("打开蓝牙" / "关闭蓝牙").
 */
import { computed } from 'vue'
import { setDeviceBluetooth, type GatewayDevice } from '../../api'
import { t } from '../../i18n'
import { useSave } from '../../hooks/useSave'
import Panel from '../Panel.vue'
import Pill from '../Pill.vue'
import AppIcon from '../AppIcon.vue'
import LedDot from '../LedDot.vue'

const props = defineProps<{
  gatewayDevice: GatewayDevice | null
  refresh?: () => Promise<void> | void
}>()

const { busy, message, tone, run } = useSave()

const bt = computed(() => props.gatewayDevice?.bluetooth ?? null)
const enabled = computed<boolean | null>(() =>
  typeof bt.value?.enabled === 'boolean' ? bt.value.enabled : null,
)
const connected = computed<boolean>(() => bt.value?.connected === true)
const peerName = computed<string>(() => bt.value?.peer_name?.trim() || '')

const statusLabel = computed(() => {
  if (enabled.value === true && connected.value) {
    return t('btStateConnected', { peer: peerName.value || 'Bluetooth' })
  }
  if (enabled.value === true) return t('btStateOn')
  if (enabled.value === false) return t('btStateOff')
  return t('btStateUnknown')
})

function formatSource(src?: string): string {
  if (!src) return ''
  if (src === 'core_set') return t('btSourceCore')
  if (src === 'button') return t('btSourceButton')
  if (src === 'device_boot') return t('btSourceBoot')
  if (src === 'local_ui') return t('btSourceLocal')
  if (src === 'hardware') return t('btSourceHardware')
  return src
}

const sourceLabel = computed(() => formatSource(bt.value?.source))

const canAct = computed(() => !!props.gatewayDevice?.stable_id && props.gatewayDevice.online)

function act(nextEnabled: boolean) {
  const id = props.gatewayDevice?.stable_id
  if (!id) return
  void run(async () => {
    const r = await setDeviceBluetooth(id, nextEnabled)
    if (props.refresh) {
      await props.refresh()
    }
    if (r.applied) {
      const src = formatSource(r.source || 'core_set')
      return r.enabled
        ? t('btAppliedOn', { source: src })
        : t('btAppliedOff', { source: src })
    }
    throw new Error(r.detail || t('btUnknownResult'))
  })
}
</script>

<template>
  <Panel
    :icon="enabled === false ? 'bluetoothOff' : 'bluetooth'"
    apply="immediate"
    :title="t('btCardTitle')"
    :hint="t('btCardHint')"
  >
    <template #actions>
      <Pill :tone="enabled === true ? 'ok' : enabled === false ? 'neutral' : 'neutral'" size="sm">
        <LedDot :state="enabled === true ? 'listening' : 'idle'" size="sm" />
        {{ statusLabel }}
        <span v-if="sourceLabel" class="bt-source mono">· {{ sourceLabel }}</span>
      </Pill>
    </template>

    <div class="bt">
      <p class="bt__rule">{{ t('btCardRule') }}</p>
      <div class="bt__buttons">
        <button
          type="button"
          class="btn"
          :disabled="busy || !canAct || enabled === true"
          @click="act(true)"
        >
          <AppIcon name="bluetooth" :size="14" /> {{ t('btActOn') }}
        </button>
        <button
          type="button"
          class="btn btn--off"
          :disabled="busy || !canAct || enabled === false"
          @click="act(false)"
        >
          <AppIcon name="bluetoothOff" :size="14" /> {{ t('btActOff') }}
        </button>
      </div>
      <p v-if="message" class="bt__result" :class="{ 'bt__result--error': tone === 'error' }">
        {{ message }}
      </p>
    </div>
  </Panel>
</template>

<style scoped>
.bt {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.bt__rule {
  color: var(--muted);
  font-size: var(--fs-sm);
  max-width: 75ch;
}

.bt__buttons {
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

.btn--off {
  border-color: var(--line-strong);
}

.bt__result {
  font-size: var(--fs-sm);
  color: var(--muted);
}

.bt__result--error {
  color: var(--danger, var(--led-error, #aa0000));
}

.bt-source {
  color: var(--muted);
  font-size: var(--fs-xs);
}
</style>
