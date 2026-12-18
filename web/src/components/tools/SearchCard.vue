<script setup lang="ts">
/**
 * Web search (M2.5, multi-provider): a registered service, not a promise.
 *
 * One card selects the search provider (DeepSeek, self-hosted SearXNG, Brave,
 * Tavily, Bocha, Serper) and configures its endpoint, result count, and
 * write-only key (optional for SearXNG). An unconfigured card sends ZERO
 * requests; the probe runs one REAL query.
 */
import { computed, ref, watch } from 'vue'
import {
  getSearch,
  putSearch,
  testSearch,
  type SearchProbe,
  type SearchProvider,
  type SearchStatus,
} from '../../api'
import { errorDetail } from '../../format'
import { t } from '../../i18n'
import { useSave } from '../../hooks/useSave'
import { useResource } from '../../hooks/useResource'
import { usePoll } from '../../hooks/usePoll'
import Panel from '../Panel.vue'
import ErrorNotice from '../ErrorNotice.vue'
import AppIcon from '../AppIcon.vue'
import Pill from '../Pill.vue'
import Toggle from '../Toggle.vue'
import Select, { type SelectOption } from '../Select.vue'
import NumberField from '../NumberField.vue'
import TextInput from '../TextInput.vue'
import PasswordField from '../PasswordField.vue'

const PROVIDER_DEFAULTS: Record<SearchProvider, string> = {
  deepseek: 'https://api.deepseek.com/v1/tools/search',
  searxng: '',
  brave: 'https://api.search.brave.com/res/v1/web/search',
  tavily: 'https://api.tavily.com/search',
  bocha: 'https://api.bochaai.com/v1/web-search',
  serper: 'https://google.serper.dev/search',
}

const PROVIDER_PLACEHOLDERS: Record<SearchProvider, string> = {
  deepseek: 'https://api.deepseek.com/v1/tools/search',
  searxng: 'http://192.168.1.10:8080',
  brave: 'https://api.search.brave.com/res/v1/web/search',
  tavily: 'https://api.tavily.com/search',
  bocha: 'https://api.bochaai.com/v1/web-search',
  serper: 'https://google.serper.dev/search',
}

const KNOWN_DEFAULT_URLS = new Set(Object.values(PROVIDER_DEFAULTS).filter(Boolean))

const search = useResource((signal) => getSearch({ signal }), { timeoutMs: 6000, retries: 1 })
usePoll(() => search.load(), 15000)

interface Draft {
  enabled: boolean
  provider: SearchProvider
  baseUrl: string
  count: number
  timeoutMs: number
  apiKey: string
  revision: string
}

const draft = ref<Draft | null>(null)
const touched = ref(false)
const probe = ref<SearchProbe | null>(null)
const probing = ref(false)
const probeError = ref('')
const { busy, message, tone, run } = useSave()

function normalizeProvider(raw?: string): SearchProvider {
  switch (raw) {
    case 'searxng':
    case 'brave':
    case 'tavily':
    case 'bocha':
    case 'serper':
      return raw
    default:
      return 'deepseek'
  }
}

function fromStatus(status: SearchStatus): Draft {
  return {
    enabled: status.enabled,
    provider: normalizeProvider(status.provider),
    baseUrl: status.base_url ?? '',
    count: status.count ?? 6,
    timeoutMs: status.timeout_ms ?? 8000,
    apiKey: '',
    revision: status.revision,
  }
}

watch(
  () => search.data.value,
  (status) => {
    if (status && (draft.value === null || !touched.value)) draft.value = fromStatus(status)
  },
  { immediate: true },
)

const providerOptions = computed<SelectOption[]>(() => [
  { value: 'deepseek', label: t('searchProviderDeepseek') },
  { value: 'searxng', label: t('searchProviderSearxng') },
  { value: 'brave', label: t('searchProviderBrave') },
  { value: 'tavily', label: t('searchProviderTavily') },
  { value: 'bocha', label: t('searchProviderBocha') },
  { value: 'serper', label: t('searchProviderSerper') },
])

const isSearxng = computed(() => draft.value?.provider === 'searxng')

const endpointPlaceholder = computed(() =>
  draft.value ? PROVIDER_PLACEHOLDERS[draft.value.provider] : PROVIDER_PLACEHOLDERS.deepseek,
)

function onProviderChange(next: string): void {
  if (!draft.value) return
  const provider = normalizeProvider(next)
  const prevUrl = draft.value.baseUrl.trim()
  draft.value.provider = provider
  if (prevUrl === '' || KNOWN_DEFAULT_URLS.has(prevUrl)) {
    draft.value.baseUrl = PROVIDER_DEFAULTS[provider]
  }
  touched.value = true
}

const stateLabel = computed(() => {
  switch (search.data.value?.state) {
    case 'ready':
      return t('searchStateReady')
    case 'disabled':
      return t('searchStateDisabled')
    default:
      return t('searchStateUnconfigured')
  }
})

const stateTone = computed(() => {
  switch (search.data.value?.state) {
    case 'ready':
      return 'ok' as const
    case 'disabled':
      return 'warn' as const
    default:
      return 'info' as const
  }
})

const maxResults = computed(() => search.data.value?.max_results ?? 8)

async function save(): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  await run(async () => {
    const status = await putSearch(
      {
        enabled: current.enabled,
        provider: current.provider,
        base_url: current.baseUrl.trim(),
        count: Math.max(1, Math.min(50, Math.round(current.count) || 6)),
        timeout_ms: current.timeoutMs,
        ...(current.apiKey ? { api_key: current.apiKey } : {}),
        revision: current.revision || undefined,
      },
      { timeoutMs: 10000 },
    )
    // Adopt the server's normalized block; the key box is always cleared so a
    // stale value can never be re-submitted by accident.
    draft.value = fromStatus(status)
    touched.value = false
    await search.load()
  })
}

async function clearKey(): Promise<void> {
  if (!draft.value) return
  await run(async () => {
    const status = await putSearch(
      { api_key: '', revision: draft.value?.revision || undefined },
      { timeoutMs: 10000 },
    )
    draft.value = fromStatus(status)
    touched.value = false
    await search.load()
  })
}

async function runProbe(): Promise<void> {
  probing.value = true
  probe.value = null
  probeError.value = ''
  try {
    probe.value = await testSearch()
  } catch (err) {
    probeError.value = errorDetail(err)
  } finally {
    probing.value = false
  }
}

function reload(): void {
  void search.load().then(() => {
    if (search.data.value) {
      draft.value = fromStatus(search.data.value)
      touched.value = false
    }
  })
  probe.value = null
  probeError.value = ''
}
</script>

<template>
  <Panel
    icon="search"
    apply="next-turn"
    :title="t('searchTitle')"
    :hint="t('searchHint')"
    :tone="search.data.value?.state === 'ready' ? 'default' : 'warn'"
  >
    <template #actions>
      <Pill :tone="stateTone" size="sm">{{ stateLabel }}</Pill>
      <Pill v-if="search.data.value" size="sm" mono>
        {{ t('searchCountPill', { n: search.data.value.count }) }}
      </Pill>
    </template>

    <ErrorNotice v-if="search.error.value" :error="search.error.value" compact @retry="search.load()" />

    <form v-if="draft" class="search__form" @submit.prevent="save">
      <Toggle v-model="draft.enabled" :label="t('searchEnabled')" @update:model-value="touched = true" />

      <Select
        :model-value="draft.provider"
        :label="t('searchProvider')"
        :options="providerOptions"
        :hint="isSearxng ? t('searchProviderHintSearxng') : t('searchProviderHintCloud')"
        @update:model-value="onProviderChange"
      />

      <TextInput
        v-model="draft.baseUrl"
        :label="t('searchBaseUrl')"
        :placeholder="endpointPlaceholder"
        :hint="isSearxng ? t('searchBaseUrlHintSearxng') : ''"
        wide
        mono
        @update:model-value="touched = true"
      />

      <PasswordField
        v-model="draft.apiKey"
        :label="isSearxng ? t('searchApiKeyOptional') : t('searchApiKey')"
        :is-set="search.data.value?.api_key_set ?? false"
        :placeholder="
          search.data.value?.api_key_set
            ? t('searchApiKeyPlaceholder')
            : isSearxng
              ? t('searchApiKeyOptionalPlaceholder')
              : t('searchApiKeyPlaceholder')
        "
        @update:model-value="touched = true"
      />

      <div class="search__grid">
        <NumberField
          v-model="draft.count"
          :label="t('searchCount')"
          :min="1"
          :max="50"
          :hint="t('searchCountHint', { max: maxResults })"
          @update:model-value="touched = true"
        />
        <NumberField
          v-model="draft.timeoutMs"
          :label="t('searchTimeout')"
          :min="500"
          :max="15000"
          @update:model-value="touched = true"
        />
      </div>

      <div class="search__actions">
        <button type="submit" class="btn btn--primary" :disabled="busy">
          <AppIcon name="save" :size="13" /> {{ busy ? t('saving') : t('save') }}
        </button>
        <button type="button" class="btn" :disabled="probing" @click="runProbe">
          <AppIcon name="probes" :size="13" /> {{ probing ? t('testing') : t('searchTest') }}
        </button>
        <button
          v-if="search.data.value?.api_key_set"
          type="button"
          class="btn btn--danger"
          :disabled="busy"
          @click="clearKey"
        >
          {{ t('searchApiKeyClear') }}
        </button>
        <button type="button" class="btn" @click="reload">
          <AppIcon name="reload" :size="13" /> {{ t('reload') }}
        </button>
        <span v-if="message" role="status" class="search__msg" :class="`search__msg--${tone}`">{{ message }}</span>
      </div>

      <p v-if="search.data.value?.detail" class="search__detail">{{ search.data.value.detail }}</p>

      <div v-if="probe" class="search__probe" role="status">
        <Pill :tone="probe.ok ? 'ok' : 'danger'" size="sm" mono>
          {{
            probe.ok
              ? t('searchProbeOk', {
                  n: probe.count,
                  requests: probe.http_requests,
                  ms: probe.latency_ms,
                })
              : t('searchProbeFail', { detail: probe.detail || probe.code || probe.state })
          }}
        </Pill>
        <template v-if="probe.samples?.length">
          <p class="search__subtitle">{{ t('searchProbeSamples') }}</p>
          <ul class="search__samples">
            <li v-for="(s, i) in probe.samples" :key="`s-${i}`">
              <span class="search__sample-title">{{ s.title }}</span>
              <span class="search__msg mono">{{ s.date || t('searchProbeNoDate') }}</span>
              <a v-if="s.url" class="search__msg mono" :href="s.url" target="_blank" rel="noreferrer noopener">
                {{ s.url }}
              </a>
            </li>
          </ul>
        </template>
      </div>
      <p v-if="probeError" role="alert" class="search__msg search__msg--error">{{ probeError }}</p>
      <p class="search__msg">{{ t('searchZeroRequests') }}</p>
    </form>
  </Panel>
</template>

<style scoped>
.search__form {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.search__grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
  gap: var(--sp-3);
  align-items: start;
}

.search__actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--sp-2);
}

.search__detail {
  font-size: var(--fs-sm);
  color: var(--muted);
}

.search__subtitle {
  font-size: var(--fs-sm);
  font-weight: 650;
  color: var(--ink-2);
}

.search__msg {
  font-size: var(--fs-sm);
  color: var(--muted);
  overflow-wrap: anywhere;
}

.search__msg--error {
  color: var(--danger);
}

.search__msg--ok {
  color: var(--ok);
}

.search__probe {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.search__samples {
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
  margin: 0;
  padding: 0;
  list-style: none;
  font-size: var(--fs-sm);
}

.search__samples li {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: var(--sp-2);
}

.search__sample-title {
  font-weight: 600;
}
</style>
