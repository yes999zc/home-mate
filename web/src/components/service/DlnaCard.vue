<script setup lang="ts">
/**
 * Built-in UPnP / DLNA Digital Media Renderer card (Music Assistant & casting).
 * Disabled by default; exposes each online gateway on the shared media channel.
 */
import { computed, ref, watch } from 'vue'
import { getDlna, putDlna, type DlnaStatus } from '../../api'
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

const dlna = useResource((signal) => getDlna({ signal }), { timeoutMs: 6000, retries: 1 })
usePoll(() => dlna.load(), 15000)

interface Draft {
  enabled: boolean
  namePrefix: string
}

const draft = ref<Draft | null>(null)
const touched = ref(false)
const { busy, message, tone, run } = useSave()

function fromStatus(status: DlnaStatus): Draft {
  return {
    enabled: status.enabled,
    namePrefix: status.name_prefix ?? '',
  }
}

watch(
  () => dlna.data.value,
  (status) => {
    if (status && (draft.value === null || !touched.value)) {
      draft.value = fromStatus(status)
    }
  },
  { immediate: true },
)

const runtime = computed(() => dlna.data.value?.runtime ?? null)
const renderers = computed(() => runtime.value?.renderers ?? [])

async function save(): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  await run(async () => {
    const status = await putDlna(
      {
        enabled: current.enabled,
        name_prefix: current.namePrefix.trim(),
      },
      { timeoutMs: 10000 },
    )
    dlna.data.value = status
    draft.value = fromStatus(status)
    touched.value = false
  })
}

function reload(): void {
  void dlna.load().then(() => {
    if (!dlna.error.value && dlna.data.value) {
      draft.value = fromStatus(dlna.data.value)
      touched.value = false
    }
  })
}
</script>

<template>
  <Panel
    icon="outputs"
    apply="immediate"
    :title="t('dlnaTitle')"
    :hint="t('dlnaHint')"
    tone="default"
  >
    <template #actions>
      <Pill :tone="dlna.data.value?.enabled ? 'ok' : 'neutral'" size="sm">
        {{ dlna.data.value?.enabled ? t('dlnaStateOn') : t('dlnaStateOff') }}
      </Pill>
    </template>

    <ErrorNotice
      v-if="dlna.error.value"
      :error="dlna.error.value"
      compact
      @retry="dlna.load()"
    />
    <div v-if="dlna.loading.value && !draft" class="muted">{{ t('loading') }}</div>

    <form v-if="draft" class="dlna__form" @submit.prevent="save">
      <div class="dlna__fields">
        <Toggle
          v-model="draft.enabled"
          :label="t('dlnaEnabled')"
          :hint="t('dlnaEnabledHint')"
          @update:model-value="touched = true"
        />
        <TextInput
          v-model="draft.namePrefix"
          :label="t('dlnaNamePrefix')"
          :placeholder="t('dlnaNamePrefixPlaceholder')"
          wide
          @update:model-value="touched = true"
        />
      </div>

      <div class="dlna__actions">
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
          class="dlna__msg"
          :class="`dlna__msg--${tone}`"
        >
          {{ message }}
        </span>
      </div>

      <div v-if="runtime && dlna.data.value?.enabled" class="dlna__runtime">
        <div class="dlna__ssdp">
          <Pill :tone="runtime.ssdp_bound ? 'ok' : 'warn'" size="sm">
            {{
              runtime.ssdp_bound
                ? t('dlnaSsdpBound')
                : t('dlnaSsdpUnbound', { detail: runtime.ssdp_error || 'UDP 1900' })
            }}
          </Pill>
        </div>

        <p class="dlna__section-title">
          {{ t('dlnaRenderersTitle', { n: renderers.length }) }}
        </p>
        <p v-if="!renderers.length" class="muted">{{ t('dlnaRenderersEmpty') }}</p>
        <ul v-else class="dlna__list">
          <li v-for="r in renderers" :key="r.device_id" class="dlna__item">
            <div class="dlna__item-head">
              <strong>{{ r.friendly_name }}</strong>
              <div class="dlna__pills">
                <Pill
                  :tone="r.transport_state === 'PLAYING' ? 'ok' : r.transport_state === 'PAUSED_PLAYBACK' ? 'warn' : 'neutral'"
                  size="sm"
                  mono
                >
                  {{ r.transport_state }}
                </Pill>
                <Pill tone="neutral" size="sm" mono>
                  {{ r.muted ? t('dlnaMuted') : t('dlnaVolume', { v: r.volume_pct }) }}
                </Pill>
                <Pill v-if="r.subscribers > 0" tone="info" size="sm" mono>
                  {{ t('dlnaSubscribers', { n: r.subscribers }) }}
                </Pill>
              </div>
            </div>
            <p v-if="r.current_title" class="dlna__meta">{{ r.current_title }}</p>
            <p class="dlna__url"><code>{{ r.description_url }}</code></p>
          </li>
        </ul>
      </div>
    </form>
  </Panel>
</template>

<style scoped>
.dlna__form {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.dlna__fields {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.dlna__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.dlna__runtime {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  padding-top: var(--sp-2);
  border-top: 1px solid var(--line);
}

.dlna__section-title {
  font-size: var(--fs-sm);
  font-weight: 650;
  color: var(--ink-2);
}

.dlna__list {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.dlna__item {
  padding: var(--sp-2) var(--sp-3);
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  background: var(--surface-2);
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
}

.dlna__item-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.dlna__pills {
  display: flex;
  align-items: center;
  gap: var(--sp-1);
  flex-wrap: wrap;
}

.dlna__meta {
  font-size: var(--fs-sm);
  color: var(--ink-2);
}

.dlna__url {
  font-size: var(--fs-xs);
  color: var(--muted);
  word-break: break-all;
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

.btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.dlna__msg--ok {
  color: var(--ok);
  font-size: var(--fs-sm);
}

.dlna__msg--error {
  color: var(--danger);
  font-size: var(--fs-sm);
}

.muted {
  color: var(--muted);
  font-size: var(--fs-sm);
}
</style>
