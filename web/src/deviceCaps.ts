/**
 * Whether Core can deliver its audio processing (the house tone) to a device.
 *
 * Core sends a tone only to a descriptor advertising an audio-EQ capability:
 * `config_block_audio_eq` (the Linux gateways advertise it unconditionally)
 * or the legacy `audio_eq` name. Android (R1) advertises neither — it shapes
 * its own sound in the app — and an ESP32 descriptor has no EQ at all, so
 * offering the tone card there would be a control that changes nothing.
 */
export function supportsCoreTone(capabilities?: readonly string[] | null): boolean {
  if (!capabilities) return false
  return capabilities.includes('config_block_audio_eq') || capabilities.includes('audio_eq')
}
