<script setup lang="ts">
/** Music: two independent sources, write-only secrets, a real probe. */
import { ref, watch } from 'vue'
import {
  getMusic,
  putMusic,
  testMusic,
  type MusicProbe,
  type MusicStatus,
} from '../../api'
import { t } from '../../i18n'
import { errorDetail } from '../../format'
import { useSave } from '../../hooks/useSave'
import { useResource } from '../../hooks/useResource'
import { usePoll } from '../../hooks/usePoll'
import Panel from '../Panel.vue'
import ErrorNotice from '../ErrorNotice.vue'
import AppIcon from '../AppIcon.vue'
import Pill from '../Pill.vue'
import Toggle from '../Toggle.vue'
import TextInput from '../TextInput.vue'
import PasswordField from '../PasswordField.vue'

const music = useResource((signal) => getMusic({ signal }), { timeoutMs: 6000, retries: 1 })
usePoll(() => music.load(), 15000)

interface Draft {
  enabled: boolean
  prefer_local: boolean
  libraryEndpoint: string
  libraryUser: string
  librarySecret: string
  onlineEndpoint: string
  onlineUser: string
  onlineSecret: string
  revision: string
}

const draft = ref<Draft | null>(null)
const touched = ref(false)
const probe = ref<MusicProbe | null>(null)
const probing = ref(false)
const probeError = ref('')
const { busy, message, tone, run } = useSave()

function fromStatus(status: MusicStatus): Draft {
  return {
    enabled: status.enabled,
    prefer_local: status.prefer_local,
    libraryEndpoint: status.library?.endpoint ?? '',
    libraryUser: status.library?.user ?? '',
    librarySecret: '',
    onlineEndpoint: status.online?.endpoint ?? '',
    onlineUser: status.online?.user ?? '',
    onlineSecret: '',
    revision: status.revision,
  }
}

watch(
  () => music.data.value,
  (status) => {
    if (status && (draft.value === null || !touched.value)) draft.value = fromStatus(status)
  },
  { immediate: true },
)

function buildPatch(current: Draft, clearWhich?: 'library' | 'online') {
  const libraryEndpoint = current.libraryEndpoint.trim()
  const onlineEndpoint = current.onlineEndpoint.trim()
  const onlineSecret = current.onlineSecret.trim()
  return {
    enabled: current.enabled,
    prefer_local: current.prefer_local,
    library: libraryEndpoint
      ? {
          endpoint: libraryEndpoint,
          user: current.libraryUser.trim(),
          ...(clearWhich === 'library'
            ? { secret: '' }
            : current.librarySecret
              ? { secret: current.librarySecret }
              : {}),
        }
      : null,
    online: onlineEndpoint
      ? {
          endpoint: onlineEndpoint,
          user: current.onlineUser.trim(),
          ...(clearWhich === 'online'
            ? { secret: '' }
            : onlineSecret
              ? { secret: onlineSecret }
              : {}),
        }
      : null,
    revision: current.revision || undefined,
  }
}

async function save(): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  await run(async () => {
    const status = await putMusic(buildPatch(current), { timeoutMs: 10000 })
    // The server returns the NEW revision; keeping the old one would make the
    // next save a 409.
    draft.value = { ...fromStatus(status), librarySecret: '', onlineSecret: '' }
    touched.value = false
    await music.load()
  })
}

async function clearSecret(which: 'library' | 'online'): Promise<void> {
  if (!draft.value) return
  const current = draft.value
  await run(async () => {
    const status = await putMusic(buildPatch(current, which), { timeoutMs: 10000 })
    draft.value = { ...fromStatus(status), librarySecret: '', onlineSecret: '' }
    touched.value = false
    await music.load()
  })
}

async function runProbe(): Promise<void> {
  probing.value = true
  probe.value = null
  probeError.value = ''
  try {
    probe.value = await testMusic()
  } catch (err) {
    probeError.value = errorDetail(err)
  } finally {
    probing.value = false
  }
}

function reload(): void {
  void music.load().then(() => {
    if (music.data.value) {
      draft.value = fromStatus(music.data.value)
      touched.value = false
    }
  })
}
</script>

<template>
  <Panel
    icon="music" apply="immediate" :title="t('musicTitle')" :hint="t('musicHint')" :tone="music.data.value?.enabled ? 'default' : 'warn'">
    <template #actions>
      <Pill :tone="music.data.value?.enabled ? 'ok' : 'warn'" size="sm">
        {{ music.data.value?.enabled ? t('configured') : t('unconfigured') }}
      </Pill>
    </template>

    <ErrorNotice
      v-if="music.error.value"
      :error="music.error.value"
      compact
      @retry="music.load()"
    />
    <div v-if="music.loading.value && !draft" class="muted">{{ t('loading') }}</div>

    <template v-if="draft">
      <div class="music__switches">
        <Toggle v-model="draft.enabled" :label="t('musicEnabled')" @update:model-value="touched = true" />
        <Toggle v-model="draft.prefer_local" :label="t('musicPreferLocal')" @update:model-value="touched = true" />
      </div>

      <div class="music__sources">
        <div class="music__source">
          <p class="music__source-title">{{ t('musicLibrary') }}</p>
          <TextInput
            v-model="draft.libraryEndpoint"
            :label="t('musicEndpoint')"
            wide
            placeholder="http://192.168.1.x:4533"
            @update:model-value="touched = true"
          />
          <TextInput v-model="draft.libraryUser" :label="t('musicUser')" @update:model-value="touched = true" />
          <PasswordField
            v-model="draft.librarySecret"
            :label="t('musicLibrarySecret')"
            :is-set="music.data.value?.library?.secret_set ?? false"
            :placeholder="music.data.value?.library?.secret_set ? t('musicSecretSet') : t('musicSecretUnset')"
            @update:model-value="touched = true"
          />
          <div v-if="music.data.value?.library?.secret_set" class="music__source-actions">
            <button
              type="button"
              class="btn btn--danger"
              :disabled="busy"
              @click="clearSecret('library')"
            >
              {{ t('musicLibrarySecretClear') }}
            </button>
          </div>
        </div>
        <div class="music__source">
          <p class="music__source-title">{{ t('musicOnline') }}</p>
          <TextInput
            v-model="draft.onlineEndpoint"
            :label="t('musicEndpoint')"
            wide
            placeholder="http://192.168.1.x:PORT"
            @update:model-value="touched = true"
          />
          <TextInput v-model="draft.onlineUser" :label="t('musicOnlineUser')" wide @update:model-value="touched = true" />
          <PasswordField
            v-model="draft.onlineSecret"
            :label="t('musicOnlineSecret')"
            :is-set="music.data.value?.online?.secret_set ?? false"
            :placeholder="music.data.value?.online?.secret_set ? t('musicSecretSet') : t('musicSecretUnset')"
            @update:model-value="touched = true"
          />
          <div v-if="music.data.value?.online?.secret_set" class="music__source-actions">
            <button
              type="button"
              class="btn btn--danger"
              :disabled="busy"
              @click="clearSecret('online')"
            >
              {{ t('musicOnlineSecretClear') }}
            </button>
          </div>
        </div>
      </div>

      <div class="music__actions">
        <button type="button" class="btn btn--primary" :disabled="busy" @click="save">
          <AppIcon name="save" :size="13" /> {{ busy ? t('saving') : t('save') }}
        </button>
        <button type="button" class="btn" :disabled="probing" @click="runProbe">
          <AppIcon name="probes" :size="13" /> {{ probing ? t('testing') : t('musicTest') }}
        </button>
        <button type="button" class="btn" @click="reload"><AppIcon name="reload" :size="13" /> {{ t('reload') }}</button>
        <span v-if="message" class="music__msg" :class="`music__msg--${tone}`">{{ message }}</span>
      </div>

      <div v-if="probe" class="music__probe" role="status" aria-live="polite">
        <Pill :tone="probe.ok ? (probe.online.warning ? 'warn' : 'ok') : 'danger'" size="sm" mono>
          {{
            probe.ok
              ? t('musicTestOk', {
                  lc: probe.library.count,
                  lms: probe.library.latency_ms,
                  oc: probe.online.count,
                  oms: probe.online.latency_ms,
                })
              : t('musicTestFail', {
                  detail:
                    probe.library.configured && !probe.library.ok
                      ? probe.library.detail
                      : probe.online.detail,
                })
          }}
        </Pill>
        <span
          v-if="
            probe.online.configured &&
            (probe.online.stream_probe?.status === 'ok' ||
              probe.online.stream_probe?.status === 'warn')
          "
          class="music__probe-sub mono"
        >
          {{
            t('musicStreamProbeOk', {
              health: probe.online.health_path ?? '/health',
              status: probe.online.stream_probe.http_status ?? 200,
              sniff: probe.online.stream_probe.sniff ?? '',
              bytes: probe.online.stream_probe.bytes_read,
            })
          }}
        </span>
        <span
          v-else-if="probe.online.configured && probe.online.ok && probe.online.stream_probe?.status === 'skipped'"
          class="music__probe-sub mono"
        >
          {{ t('musicStreamProbeSkipped', { health: probe.online.health_path ?? '/health' }) }}
        </span>
        <Pill
          v-if="probe.online.warning || probe.online.stream_probe?.warning"
          tone="warn"
          size="sm"
        >
          {{ probe.online.warning || probe.online.stream_probe?.warning }}
        </Pill>
      </div>
      <p v-if="probeError" class="music__msg music__msg--error">{{ probeError }}</p>
    </template>
  </Panel>
</template>

<style scoped>
.music__switches {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.music__sources {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
  gap: var(--sp-4);
  align-items: start;
}

.music__source {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  padding: var(--sp-3);
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  background: var(--surface-2);
}

.music__source-title {
  font-size: var(--fs-sm);
  font-weight: 650;
  color: var(--ink-2);
}

.music__source-actions {
  display: flex;
  justify-content: flex-start;
  padding-top: var(--sp-1);
}

.music__actions {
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

.music__msg--ok {
  color: var(--ok);
  font-size: var(--fs-sm);
}

.music__msg--error {
  color: var(--danger);
  font-size: var(--fs-sm);
}

.music__probe {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--sp-2);
}

.music__probe-sub {
  color: var(--muted);
  font-size: var(--fs-xs);
}

.muted {
  color: var(--muted);
  font-size: var(--fs-sm);
}
</style>
