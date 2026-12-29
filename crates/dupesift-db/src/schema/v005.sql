UPDATE fingerprint_signals SET audio_fingerprint = NULL
 WHERE audio_fingerprint IS NOT NULL
   AND (length(audio_fingerprint) < 4 OR substr(audio_fingerprint, 1, 4) <> x'41554432');
