/**
 * Console-driven OTA loop (contract v0.36): channel check/fetch, artifact
 * upload, per-device apply/status. The one-time download URL is consumed by
 * the GATEWAY, never by the console, so there is no client for it here.
 */
import { request, type RequestOptions } from './client'

export interface OtaArtifact {
  artifact_id: string
  sha256: string
  size: number
  /** Known for channel fetches; null for raw console uploads. */
  version_code: number | null
  version: string | null
  source: 'upload' | 'channel' | string
  added_ms: number
}

export interface OtaChannelState {
  channel_url: string | null
  artifacts: OtaArtifact[]
}

export interface OtaChannelManifest {
  version: string
  version_code: number
  url: string
  sha256: string
  size: number
}

export type OtaLifecycleState =
  | 'idle'
  | 'preparing'
  | 'pushing'
  | 'device_downloading'
  | 'device_verifying'
  | 'device_installing'
  | 'awaiting_reboot'
  | 'done'
  | 'failed'

export interface OtaStatus {
  state: OtaLifecycleState
  stage: string | null
  percent: number | null
  error: string | null
  version_code: number | null
  updated_at: number
  target_sha256: string | null
  target_version_code: number | null
  capable: boolean
  connected: boolean
}

export const getOtaChannel = (opts?: RequestOptions) =>
  request<OtaChannelState>('/api/v0/ota/channel', {}, opts)

export const putOtaChannel = (channelUrl: string | null, opts?: RequestOptions) =>
  request<OtaChannelState>(
    '/api/v0/ota/channel',
    { method: 'PUT', body: JSON.stringify({ channel_url: channelUrl }) },
    opts,
  )

export const checkOtaChannel = (channelUrl?: string, opts?: RequestOptions) =>
  request<OtaChannelManifest>(
    '/api/v0/ota/channel/check',
    { method: 'POST', body: JSON.stringify({ channel_url: channelUrl ?? '' }) },
    { timeoutMs: 35000, ...opts },
  )

export const fetchOtaChannel = (channelUrl?: string, opts?: RequestOptions) =>
  request<OtaArtifact & { version?: string | null }>(
    '/api/v0/ota/channel/fetch',
    { method: 'POST', body: JSON.stringify({ channel_url: channelUrl ?? '' }) },
    { timeoutMs: 320000, ...opts },
  )

export const uploadOtaArtifact = (file: File, opts?: RequestOptions) => {
  const form = new FormData()
  form.append('file', file)
  return request<{ artifact_id: string; sha256: string; size: number; version_code: number | null }>(
    '/api/v0/ota/artifacts',
    { method: 'POST', body: form },
    { timeoutMs: 120000, ...opts },
  )
}

export const applyDeviceOta = (
  id: string,
  body: { artifact_id: string; version_code?: number },
  opts?: RequestOptions,
) =>
  request<{ device: string; state: string; token: string; url: string; expires_ms: number }>(
    `/api/v0/devices/${encodeURIComponent(id)}/ota/apply`,
    { method: 'POST', body: JSON.stringify(body) },
    opts,
  )

export const getDeviceOtaStatus = (id: string, opts?: RequestOptions) =>
  request<OtaStatus>(
    `/api/v0/devices/${encodeURIComponent(id)}/ota/status`,
    {},
    opts,
  )

/** True while the device-side loop occupies the device (poll it live). */
export function otaInFlight(state: OtaLifecycleState): boolean {
  return !['idle', 'done', 'failed'].includes(state)
}

/**
 * UI-level inference only (same rule as `isDeviceIdleGated`): an Android
 * gateway declares an `android*` acoustic profile version. Core never gates
 * on this - it is only which CARD the console renders.
 */
export function isAndroidLike(gatewayDevice?: { profile_version?: string | null } | null): boolean {
  const pv = (gatewayDevice?.profile_version ?? '').trim().toLowerCase()
  return pv.startsWith('android')
}
