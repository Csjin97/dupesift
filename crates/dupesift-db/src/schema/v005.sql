-- v005: drop audio fingerprints stored before the AUD2 tagged format (v0.3.x databases).
-- Data only. Before, the daemon ran this UPDATE on every start; it is derived data, so the
-- cleared files fall back to the pending-audio queue and are fingerprinted again.
UPDATE fingerprint_signals SET audio_fingerprint = NULL
 WHERE audio_fingerprint IS NOT NULL
   AND (length(audio_fingerprint) < 4 OR substr(audio_fingerprint, 1, 4) <> x'41554432');
