-- AUD2 could not distinguish a missing stream from failed analysis.
-- Re-extract only the audio sidecar. NULL keeps its existing pending meaning.
UPDATE fingerprint_signals SET audio_fingerprint = NULL WHERE audio_fingerprint IS NOT NULL;
