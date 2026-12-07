<script setup lang="ts">
/**
 * Multimodal Vision (VLM) service card for `camera_look`.
 *
 * Mirrors SearchCard's `touched` dirty-draft guard + write-only Vault key
 * management (`apiKey` omitted keeps stored key; explicit Clear sends `""`),
 * while reporting `GET /api/v0/config/services/vision` state honestly.
 */
import { computed, ref, watch } from 'vue'
import {
  getVisionConfig,
  putVisionConfig,
  testVisionConfig,
  type VisionProbe,
  type VisionStatus,
} from '../../api'
import { clamp, errorDetail } from '../../format'
import { t } from '../../i18n'
import { useSave } from '../../hooks/useSave'
import { useResource } from '../../hooks/useResource'
import Panel from '../Panel.vue'
import ErrorNotice from '../ErrorNotice.vue'
import AppIcon from '../AppIcon.vue'
import Pill from '../Pill.vue'
import Toggle from '../Toggle.vue'
import TextInput from '../TextInput.vue'
import NumberField from '../NumberField.vue'
import PasswordField from '../PasswordField.vue'
import Select from '../Select.vue'

const resource = useResource((signal) => getVisionConfig({ signal }), {
  timeoutMs: 5000,
  retries: 1,
})
void resource.load()

interface Draft {
  enabled: boolean
  baseUrl: string
  model: string
  timeoutSecs: number
  thinking: string
  apiKey: string
}

const draft = ref<Draft | null>(null)
const touched = ref(false)
const probe = ref<VisionProbe | null>(null)
const probing = ref(false)
const probeError = ref('')
const { busy, message, tone, run } = useSave()

const thinkingOptions = computed(() => [
  { value: 'disabled', label: t('thinkingDisabled') },
  { value: '', label: t('thinkingDefault') },
  { value: 'enabled', label: t('thinkingEnabled') },
])

function fromStatus(status: VisionStatus): Draft {
  return {
    enabled: status.enabled,
    baseUrl: status.base_url ?? '',
    model: status.model ?? '',
    timeoutSecs: status.timeout_secs ?? 20,
    thinking: status.thinking ?? 'disabled',
    apiKey: '',
  }
}

watch(
  () => resource.data.value,
  (status) => {
    if (status && (draft.value === null || !touched.value)) {
      draft.value = fromStatus(status)
    }
  },
  { immediate: true },
)

const stateWord = computed(() => resource.data.value?.state ?? 'unconfigured')
const apiKeySet = computed(() => resource.data.value?.api_key_set ?? false)

const stateLabel = computed(() => {
  switch (stateWord.value) {
    case 'ready':
      return t('searchStateReady')
    case 'disabled':
      return t('searchStateDisabled')
    default:
      return t('searchStateUnconfigured')
  }
})

const stateTone = computed(() => {
  switch (stateWord.value) {
    case 'ready':
      return 'ok' as const
    case 'disabled':
      return 'warn' as const
    default:
      return 'info' as const
  }
})

async function save(): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  const trimmedKey = current.apiKey.trim()
  await run(async () => {
    const status = await putVisionConfig({
      enabled: current.enabled,
      base_url: current.baseUrl.trim(),
      model: current.model.trim(),
      timeout_secs: clamp(Math.round(current.timeoutSecs) || 20, 2, 60),
      thinking: current.thinking,
      ...(trimmedKey ? { api_key: trimmedKey } : {}),
    })
    resource.data.value = status
    draft.value = fromStatus(status)
    touched.value = false
  })
}

async function clearKey(): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  await run(async () => {
    const status = await putVisionConfig({
      enabled: current.enabled,
      base_url: current.baseUrl.trim(),
      model: current.model.trim(),
      timeout_secs: clamp(Math.round(current.timeoutSecs) || 20, 2, 60),
      thinking: current.thinking,
      api_key: '',
    })
    resource.data.value = status
    draft.value = fromStatus(status)
    touched.value = false
  })
}

async function runProbe(): Promise<void> {
  probing.value = true
  probe.value = null
  probeError.value = ''
  try {
    probe.value = await testVisionConfig()
  } catch (err) {
    probeError.value = errorDetail(err)
  } finally {
    probing.value = false
  }
}

function reload(): void {
  void resource.load().then(() => {
    if (!resource.error.value && resource.data.value) {
      draft.value = fromStatus(resource.data.value)
      touched.value = false
    }
  })
  probe.value = null
  probeError.value = ''
}
</script>

<template>
  <Panel icon="vision" apply="next-turn" :title="t('visionTitle')" :hint="t('visionHint')">
    <template #actions>
      <Pill :tone="stateTone" size="sm">{{ stateLabel }}</Pill>
      <Pill :tone="apiKeySet ? 'ok' : 'neutral'" size="sm" mono>
        {{ t('providerKeyState', { state: apiKeySet ? t('apiKeySet') : t('apiKeyUnset') }) }}
      </Pill>
    </template>

    <ErrorNotice
      v-if="resource.error.value"
      :error="resource.error.value"
      compact
      @retry="resource.load()"
    />

    <div v-if="draft" class="vision">
      <Toggle
        v-model="draft.enabled"
        :label="t('visionEnabled')"
        @update:model-value="touched = true"
      />

      <div class="vision__grid">
        <TextInput
          v-model="draft.baseUrl"
          :label="t('visionBaseUrl')"
          :hint="t('visionBaseUrlHint')"
          placeholder="https://api.openai.com/v1"
          wide
          mono
          @update:model-value="touched = true"
        />
        <TextInput
          v-model="draft.model"
          :label="t('visionModel')"
          :hint="t('visionModelHint')"
          placeholder="gpt-4o-mini / qwen2.5-vl"
          @update:model-value="touched = true"
        />
        <NumberField
          v-model="draft.timeoutSecs"
          :label="t('visionTimeout')"
          :min="2"
          :max="60"
          :step="1"
          :unit="t('unitSec')"
          @update:model-value="touched = true"
        />
        <Select
          v-model="draft.thinking"
          :label="t('thinkingMode')"
          :options="thinkingOptions"
          @update:model-value="touched = true"
        />
        <PasswordField
          v-model="draft.apiKey"
          :label="t('visionApiKey')"
          :hint="t('visionApiKeyHint')"
          :is-set="apiKeySet"
          :placeholder="apiKeySet ? t('searchApiKeyPlaceholder') : ''"
          @update:model-value="touched = true"
        />
      </div>

      <div class="vision__actions">
        <button type="button" class="btn btn--primary" :disabled="busy" @click="save">
          <AppIcon name="save" :size="13" /> {{ busy ? t('saving') : t('visionSave') }}
        </button>
        <button type="button" class="btn" :disabled="probing" @click="runProbe">
          <AppIcon name="probes" :size="13" /> {{ probing ? t('testing') : t('visionTest') }}
        </button>
        <button
          v-if="apiKeySet"
          type="button"
          class="btn btn--danger"
          :disabled="busy"
          @click="clearKey"
        >
          {{ t('visionApiKeyClear') }}
        </button>
        <button type="button" class="btn" @click="reload">
          <AppIcon name="reload" :size="13" /> {{ t('reload') }}
        </button>
        <span v-if="message" class="vision__msg" :class="`vision__msg--${tone}`">{{ message }}</span>
      </div>

      <div v-if="probe" class="vision__probe">
        <Pill :tone="probe.ok ? 'ok' : 'danger'" size="sm" mono>
          {{
            probe.ok
              ? t('visionTestOk', {
                  model: probe.model || draft.model || 'VLM',
                  sample: probe.sample || 'OK',
                  ms: probe.latency_ms,
                })
              : t('visionTestFail', { detail: probe.detail || probe.code || stateLabel })
          }}
        </Pill>
      </div>
      <p v-if="probeError" class="vision__msg vision__msg--error">{{ probeError }}</p>
    </div>
  </Panel>
</template>

<style scoped>
.vision {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.vision__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(15rem, 1fr));
  gap: var(--sp-3);
}

.vision__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.vision__probe {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.vision__msg {
  margin: 0;
  font-size: var(--fs-xs);
  color: var(--muted);
}

.vision__msg--ok {
  color: var(--ok);
  font-size: var(--fs-sm);
}

.vision__msg--error {
  color: var(--danger);
  font-size: var(--fs-sm);
}
</style>
