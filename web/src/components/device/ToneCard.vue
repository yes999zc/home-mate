<script setup lang="ts">
/**
 * Sound style (M6c-2) — since C2 slice 2 a PER-DEVICE control on the device
 * page: what is shown and saved here is this speaker's own tone. When the
 * device has no override the card shows the household default and marks it
 * as inherited; "恢复默认" drops the override and follows the household
 * default again.
 *
 * The voicing is fixed — EchoMuse's biscuit numbers: the driver correction
 * measured on this unit, its bass guard (the stock MBCL band 1) and three
 * compressors. On top sits a ten-band graphic EQ the user owns: octave
 * centres 31.5 Hz … 16 kHz, Q 1.4, ±12 dB in 0.5 dB steps.
 *
 * The three presets are fits of the curves we tuned by ear on 2026-11-14
 * (a 3-band shape) onto these ten octave bands: RMS error 0.4–0.5 dB, worst
 * point ~1.3 dB, so 均衡 sounds like the setting the user approved.
 */
import { computed, ref, watch } from 'vue'
import {
  getDeviceAudio,
  putDeviceAudio,
  type AudioCurve,
  type EqBandConfig,
} from '../../api'
import { t } from '../../i18n'
import { useSave } from '../../hooks/useSave'
import Panel from '../Panel.vue'
import Pill from '../Pill.vue'
import Toggle from '../Toggle.vue'
import EmptyState from '../EmptyState.vue'
import ErrorNotice from '../ErrorNotice.vue'
import GraphicEq from './GraphicEq.vue'

type Preset = 'balanced' | 'treble' | 'bass' | 'custom'
type ActiveCurve = Exclude<AudioCurve, 'off'>

/** Octave centres of the graphic EQ (the firmware's peaking bands at Q 1.4). */
const BANDS = [31.5, 63, 125, 250, 500, 1000, 2000, 4000, 8000, 16000]
const Q = 1.4

/** Fit of the ear-tuned 3-band shapes onto these ten bands. */
const PRESETS: Record<Exclude<Preset, 'custom'>, number[]> = {
  balanced: [0, -1, -4.5, -4.5, -1, -0.5, 1, 4, 2, 0.5],
  treble: [-0.5, -1, -6, -6, -1, -0.5, 1.5, 6, 4, 0.5],
  bass: [0, -0.5, -1.5, -1.5, -0.5, 0, 0.5, 2, 0, 0],
}

const props = defineProps<{ device: string }>()

const gains = ref<number[]>(BANDS.map(() => 0))
const loaded = ref(false)
const loadError = ref<unknown>(null)
/** The config as loaded: the curve and any band this editor does not show are
 * carried back on save, so opening the card cannot silently rewrite them. */
const baseCurve = ref<AudioCurve>('echomuse')
/** Last non-bypass curve seen in this session (or server default when booting
 * directly into `off`), restored when re-enabling audio processing. */
const restoreCurve = ref<ActiveCurve>('echomuse')
/** Server-advertised non-bypass default curve (fallback when restoring
 * `'custom'` with zero bands, which `AudioEqConfig::validate()` rejects). */
const defaultCurve = ref<ActiveCurve>('echomuse')
const hasActiveCurve = ref(false)
const offGrid = ref<EqBandConfig[]>([])
/** C2 slice 2: this device's override and the inherited baseline. */
const hasOverride = ref(false)
/** Q as loaded per grid frequency: an unchanged save must not rewrite it
 * (the stored config may be a 3-band shape with Q 0.6/1.2/1.0). */
const originalQ = ref<Record<number, number>>({})
const { busy, message, tone, run } = useSave()

const processingEnabled = computed<boolean>({
  get: () => baseCurve.value !== 'off',
  set: (on: boolean) => {
    if (!on) {
      baseCurve.value = 'off'
      return
    }
    const hasBands = toBands(gains.value).length + offGrid.value.length > 0
    baseCurve.value = restoreCurve.value === 'custom' && !hasBands ? defaultCurve.value : restoreCurve.value
  },
})

const preset = computed<Preset>(() => {
  for (const key of Object.keys(PRESETS) as Array<Exclude<Preset, 'custom'>>) {
    const p = PRESETS[key]
    if (p.every((v, i) => Math.abs(v - (gains.value[i] ?? 0)) < 0.01)) return key
  }
  return 'custom'
})

function applyPreset(key: Exclude<Preset, 'custom'>): void {
  if (!processingEnabled.value) return
  gains.value = PRESETS[key].slice()
  // A preset IS the user curve: hidden off-grid bands from an older shape
  // must not be re-sent (they made Balanced 11 bands and Treble 12, which the
  // API rejects — audit 2026-11-14).
  offGrid.value = []
  originalQ.value = {}
}

function toBands(values: number[]): EqBandConfig[] {
  return BANDS.map((freq, i) => ({
    freq,
    gain_db: values[i] ?? 0,
    q: originalQ.value[freq] ?? Q,
  })).filter((b) => b.gain_db !== 0)
}

function fromBands(bands: EqBandConfig[]): number[] {
  return BANDS.map((freq) => {
    const hit = bands.find((b) => Math.abs(b.freq - freq) < 1)
    return hit ? hit.gain_db : 0
  })
}

async function load(): Promise<void> {
  try {
    const cfg = await getDeviceAudio(props.device)
    gains.value = fromBands(cfg.audio_eq.bands)
    baseCurve.value = cfg.audio_eq.curve
    if (cfg.default?.curve && cfg.default.curve !== 'off') {
      defaultCurve.value = cfg.default.curve
    }
    hasOverride.value = cfg.has_override
    if (cfg.audio_eq.curve !== 'off') {
      restoreCurve.value = cfg.audio_eq.curve
      hasActiveCurve.value = true
    } else if (!hasActiveCurve.value) {
      restoreCurve.value = defaultCurve.value
    }
    originalQ.value = Object.fromEntries(
      cfg.audio_eq.bands
        .filter((b) => BANDS.some((f) => Math.abs(b.freq - f) < 1))
        .map((b) => [b.freq, b.q]),
    )
    offGrid.value = cfg.audio_eq.bands
      .filter((b) => !BANDS.some((f) => Math.abs(b.freq - f) < 1))
      .map((b) => ({ ...b }))
    loaded.value = true
    loadError.value = null
  } catch (e) {
    // Without this the card sat on "Loading" forever (audit 2026-11-14).
    loadError.value = e
    throw e
  }
}

function retry(): void {
  loadError.value = null
  loaded.value = false
  void load().catch(() => undefined)
}

watch(
  () => [props.device, loaded.value] as const,
  ([device]) => {
    if (!loaded.value && device) void load().catch(() => undefined)
  },
  { immediate: true },
)

async function save(): Promise<void> {
  await run(async () => {
    const res = await putDeviceAudio(props.device, {
      curve: baseCurve.value,
      bands: [...toBands(gains.value), ...offGrid.value],
    })
    await load()
    // HTTP 200 can still mean "saved, not applied" (the device is offline, or
    // the push failed). The card must not show a green tick for that.
    const failed = (res.errors ?? []) as Array<{ device?: string; error?: string }>
    if (res.state !== 'applied' || failed.length) {
      const why = failed.map((e) => `${e.device ?? '?'}: ${e.error ?? '?'}`).join('; ')
      // A save can succeed while the speaker does not change: name the
      // backend reason instead of a generic failure.
      const unsupported = res.reason === 'device_not_eq_capable'
      const nothingTookIt = res.reason === 'no_eq_capable_device' || unsupported
      throw new Error(
        (unsupported
          ? t('toneSavedDeviceUnsupported')
          : nothingTookIt
            ? t('toneSavedNoEqDevice')
            : t('toneSavedNotApplied')) + (why ? ' — ' + why : ''),
      )
    }
  })
}

/** Drop this device's override: follow the household default again. */
async function inherit(): Promise<void> {
  await run(async () => {
    const res = await putDeviceAudio(props.device, { inherit: true })
    await load()
    const failed = (res.errors ?? []) as Array<{ device?: string; error?: string }>
    if (res.state !== 'applied' || failed.length) {
      const why = failed.map((e) => `${e.device ?? '?'}: ${e.error ?? '?'}`).join('; ')
      throw new Error(t('toneSavedNotApplied') + (why ? ' — ' + why : ''))
    }
  })
}

function reset(): void {
  applyPreset('balanced')
}
</script>

<template>
  <Panel icon="volume" apply="immediate" :title="t('toneTitle')" :hint="t('toneHint')">
    <template #actions>
      <Pill v-if="loaded && !processingEnabled" size="sm" tone="warn">{{ t('toneBypassedBadge') }}</Pill>
      <!-- C2 slice 2: the card edits THIS device. Without an override it
           says so — the household default is what the speaker plays. -->
      <Pill v-if="loaded" size="sm" :tone="hasOverride ? 'info' : 'neutral'">
        {{ hasOverride ? t('toneScopeDevice') : t('toneScopeInherited') }}
      </Pill>
    </template>
    <ErrorNotice v-if="loadError" :error="loadError" @retry="retry" />
    <EmptyState v-else-if="!loaded" :title="t('loading')" />
    <template v-else>
      <Toggle
        v-model="processingEnabled"
        :label="t('toneProcessing')"
        :hint="processingEnabled ? t('toneProcessingOnHint') : t('toneProcessingOffHint')"
        :disabled="busy"
      />

      <div class="tone__presets">
        <button
          v-for="key in (['balanced', 'treble', 'bass'] as const)"
          :key="key"
          type="button"
          class="tone__preset"
          :class="{ 'tone__preset--on': processingEnabled && preset === key }"
          :disabled="busy || !processingEnabled"
          @click="applyPreset(key)"
        >
          {{ key === 'balanced' ? t('tonePresetBalanced') : key === 'treble' ? t('tonePresetTreble') : t('tonePresetBass') }}
        </button>
        <button
          type="button"
          class="tone__preset"
          :class="{ 'tone__preset--on': processingEnabled && preset === 'custom' }"
          disabled
        >
          {{ t('tonePresetCustom') }}
        </button>
        <span class="tone__spacer"></span>
        <button type="button" class="btn" :disabled="busy || !processingEnabled" @click="reset">{{ t('toneReset') }}</button>
        <button
          v-if="hasOverride"
          type="button"
          class="btn"
          :disabled="busy"
          :title="t('toneScopeInherited')"
          @click="inherit"
        >
          {{ t('toneResetToDefault') }}
        </button>
      </div>

      <GraphicEq v-model="gains" :bands="BANDS" :disabled="busy || !processingEnabled" />

      <p class="tone__note">{{ processingEnabled ? t('toneNote') : t('toneBypassNote') }}</p>
      <p v-if="!hasOverride" class="tone__note">{{ t('toneInheritedNote') }}</p>

      <div class="tone__actions">
        <button type="button" class="btn btn--primary" :disabled="busy" @click="save">
          {{ busy ? t('saving') : t('toneSave') }}
        </button>
        <span v-if="message" class="tone__msg" :class="`tone__msg--${tone}`">{{ message }}</span>
      </div>
    </template>
  </Panel>
</template>

<style scoped>
.tone__presets {
  display: flex;
  gap: var(--sp-2);
  flex-wrap: wrap;
  align-items: center;
}

.tone__preset {
  border: 1px solid var(--line-strong);
  background: var(--surface-2);
  color: var(--ink);
  border-radius: var(--r-sm);
  padding: 0.28rem var(--sp-3);
  font-size: var(--fs-sm);
  cursor: pointer;
}

.tone__preset--on {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--on-accent);
}

.tone__preset:disabled {
  cursor: default;
  opacity: 0.85;
}

.tone__spacer {
  flex: 1 1 auto;
}

.tone__note {
  margin: 0;
  font-size: var(--fs-sm);
  color: var(--muted);
}

.tone__actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}

.tone__msg--ok {
  color: var(--ok);
  font-size: var(--fs-sm);
}

.tone__msg--error {
  color: var(--danger);
  font-size: var(--fs-sm);
}
</style>
