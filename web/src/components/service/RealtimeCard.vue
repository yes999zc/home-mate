<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import {
  getRealtimeConfig,
  putRealtimeConfig,
  testRealtimeConfig,
  type RealtimeProviderKind,
} from '../../api'
import { t } from '../../i18n'
import { errorDetail } from '../../format'
import { useResource } from '../../hooks/useResource'
import Panel from '../Panel.vue'
import Toggle from '../Toggle.vue'
import Select from '../Select.vue'
import TextInput from '../TextInput.vue'
import NumberField from '../NumberField.vue'
import PasswordField from '../PasswordField.vue'
import LoadingBlock from '../LoadingBlock.vue'
import ErrorNotice from '../ErrorNotice.vue'

const resource = useResource((signal) => getRealtimeConfig({ signal }), {
  timeoutMs: 5000,
  retries: 1,
})
void resource.load()

const enabled = ref(false)
const provider = ref<RealtimeProviderKind>('volc')
const endpoint = ref('')
const model = ref('')
const voice = ref('')
const idleTimeoutSecs = ref(120)
const apiKey = ref('')
const apiKeySet = ref(false)
const usingTtsFallback = ref(false)
const stateWord = ref('unconfigured')
const busy = ref(false)
const message = ref('')
const tone = ref<'ok' | 'error'>('ok')

function normalizeProvider(v: unknown): RealtimeProviderKind {
  return v === 'local' ? 'local' : 'volc'
}

const providerOptions = computed(() => [
  { value: 'volc', label: t('realtimeProviderVolc') },
  { value: 'local', label: t('realtimeProviderLocal') },
])

const endpointPlaceholder = computed(() =>
  provider.value === 'volc'
    ? 'wss://openspeech.bytedance.com/api/v3/duplex/realtime/dialogue'
    : 'ws://<mac-studio-ip>:8950/v1/realtime',
)

watch(
  () => resource.data.value,
  (res) => {
    if (!res) return
    enabled.value = res.enabled
    provider.value = normalizeProvider(res.provider)
    endpoint.value = res.endpoint
    model.value = res.model
    voice.value = res.voice
    idleTimeoutSecs.value = res.idle_timeout_secs
    apiKeySet.value = res.api_key_set
    usingTtsFallback.value = res.using_tts_key_fallback
    stateWord.value = res.state
  },
  { immediate: true },
)

function stateLabel(state: string): string {
  switch (state) {
    case 'ready':
      return t('searchStateReady')
    case 'disabled':
      return t('searchStateDisabled')
    case 'unconfigured':
      return t('searchStateUnconfigured')
    default:
      return state
  }
}

async function save(): Promise<void> {
  busy.value = true
  message.value = ''
  try {
    const res = await putRealtimeConfig({
      enabled: enabled.value,
      provider: provider.value,
      endpoint: endpoint.value.trim(),
      model: model.value.trim(),
      voice: voice.value.trim(),
      idle_timeout_secs: idleTimeoutSecs.value,
      ...(apiKey.value.trim() ? { api_key: apiKey.value.trim() } : {}),
    })
    enabled.value = res.enabled
    provider.value = normalizeProvider(res.provider)
    endpoint.value = res.endpoint
    model.value = res.model
    voice.value = res.voice
    idleTimeoutSecs.value = res.idle_timeout_secs
    apiKeySet.value = res.api_key_set
    usingTtsFallback.value = res.using_tts_key_fallback
    stateWord.value = res.state
    apiKey.value = ''
    tone.value = 'ok'
    message.value = stateLabel(res.state)
  } catch (err) {
    tone.value = 'error'
    message.value = errorDetail(err)
  } finally {
    busy.value = false
  }
}

async function testConn(): Promise<void> {
  busy.value = true
  message.value = ''
  try {
    const res = await testRealtimeConfig()
    tone.value = res.ok ? 'ok' : 'error'
    if (res.ok) {
      message.value = t('realtimeTestOk', { ms: res.latency_ms ?? 0 })
    } else {
      message.value = res.detail || stateLabel(stateWord.value)
    }
  } catch (err) {
    tone.value = 'error'
    message.value = errorDetail(err)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Panel icon="duplex" apply="immediate" :title="t('realtimeTitle')" :hint="t('realtimeHint')">
    <ErrorNotice
      v-if="resource.error.value"
      :error="resource.error.value"
      :compact="resource.data.value !== null"
      @retry="resource.load"
    />
    <LoadingBlock v-else-if="resource.loading.value && !resource.data.value" :label="t('loading')" />

    <div v-else class="rt">
      <Toggle v-model="enabled" :label="t('realtimeEnabled')" />

      <div class="rt__grid">
        <Select
          :model-value="provider"
          :label="t('realtimeProvider')"
          :options="providerOptions"
          @update:model-value="(v) => (provider = normalizeProvider(v))"
        />
        <TextInput
          v-model="endpoint"
          :label="t('realtimeEndpoint')"
          :placeholder="endpointPlaceholder"
        />
        <TextInput
          v-model="model"
          :label="t('realtimeModel')"
          placeholder="1.2.6.1"
        />
        <TextInput
          v-model="voice"
          :label="t('realtimeVoice')"
          placeholder="zh_female_xiaohe_jupiter_bigtts"
        />
        <NumberField
          v-model="idleTimeoutSecs"
          :label="t('realtimeIdleTimeout')"
          :min="30"
          :max="1800"
          :step="10"
        />
        <PasswordField
          v-model="apiKey"
          :label="t('realtimeApiKey')"
          :is-set="apiKeySet"
        />
      </div>

      <p v-if="usingTtsFallback && provider === 'volc'" class="rt__note">
        {{ t('realtimeUsingTtsFallback') }}
      </p>

      <div class="rt__actions">
        <button type="button" class="btn btn--primary" :disabled="busy" @click="save">
          {{ t('realtimeSave') }}
        </button>
        <button type="button" class="btn" :disabled="busy" @click="testConn">
          {{ t('realtimeTest') }}
        </button>
        <span v-if="message" class="rt__msg" :class="`rt__msg--${tone}`">{{ message }}</span>
      </div>
    </div>
  </Panel>
</template>

<style scoped>
.rt {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.rt__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
  gap: var(--sp-3);
}

.rt__note {
  margin: 0;
  font-size: var(--fs-xs);
  color: var(--muted);
}

.rt__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.btn {
  border: 1px solid var(--line-strong);
  background: var(--surface-2);
  color: var(--ink);
  border-radius: var(--r-sm);
  padding: 0.25rem var(--sp-3);
  font-size: var(--fs-sm);
  cursor: pointer;
}

.btn--primary {
  border-color: var(--accent);
  color: var(--accent);
}

.btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.rt__msg--ok {
  color: var(--ok);
  font-size: var(--fs-sm);
}

.rt__msg--error {
  color: var(--danger);
  font-size: var(--fs-sm);
}
</style>
