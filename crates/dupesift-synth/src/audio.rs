use std::path::Path;

use dupesift_core::types::Codec;
use dupesift_core::{Error, Result};

use crate::plan::{plan, secs};
use crate::{ClipVariant, Recipe, SplitMix64};

/// Additive fixtures: legacy render plans and their random streams stay untouched.
pub fn plan_audio_corpus(
    source: &Path,
    duration_ms: u64,
    seed: u64,
    out_dir: &Path,
) -> Result<Vec<ClipVariant>> {
    let third = duration_ms / 3;
    if third == 0 {
        return Err(Error::Unsupported(
            "audio corpus needs at least 3 ms".into(),
        ));
    }
    let reference = audio_plan(
        source,
        None,
        duration_ms,
        seed,
        "audio_source",
        Some(seed),
        out_dir,
    )?;
    let mut variants = vec![reference.clone()];
    for (label, tone) in [
        ("audio_partial", None),
        ("audio_silent", None),
        ("audio_redub", Some(seed ^ 0x7265_6475_6221)),
    ] {
        variants.push(audio_plan(
            &reference.plan.output,
            Some(third),
            third,
            seed,
            label,
            tone,
            out_dir,
        )?);
    }
    variants.push(audio_plan(
        source,
        None,
        duration_ms,
        seed,
        "audio_shared_bed",
        Some(0x6d75_7369_6321),
        out_dir,
    )?);
    Ok(variants)
}

#[allow(clippy::too_many_arguments)]
fn audio_plan(
    source: &Path,
    clip_start_ms: Option<u64>,
    duration_ms: u64,
    seed: u64,
    label: &'static str,
    tone: Option<u64>,
    out_dir: &Path,
) -> Result<ClipVariant> {
    let recipe = Recipe::reencode(source, Codec::H264);
    let mut render = plan(&recipe, seed, out_dir)?;
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    render.output = out_dir.join(format!("{stem}.{label}.{seed:016x}.mkv"));
    render.args.pop();
    if let Some(tone_seed) = tone {
        let input_end = render
            .args
            .iter()
            .position(|a| a == "-i")
            .expect("plan input")
            + 2;
        render.args.splice(
            input_end..input_end,
            [
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                tone_source(tone_seed).into(),
            ],
        );
    }
    if label != "audio_silent" {
        render.args.retain(|a| a != "-an");
        render.args.extend(
            [
                "-map",
                "0:v:0",
                "-map",
                if tone.is_some() { "1:a:0" } else { "0:a:0" },
                "-c:a",
                "pcm_s16le",
                "-ar",
                "8000",
                "-ac",
                "1",
            ]
            .map(Into::into),
        );
    }
    if let Some(start) = clip_start_ms {
        // Decode before seeking: input seeking can skip a partial PCM packet in MKV.
        render.args.extend(["-ss".into(), secs(start).into()]);
    }
    render.args.extend(["-t".into(), secs(duration_ms).into()]);
    render.args.push(render.output.clone().into_os_string());
    Ok(ClipVariant {
        label,
        plan: render,
    })
}

fn tone_source(seed: u64) -> String {
    let mut rng = SplitMix64::new(seed);
    // Vary pitch and amplitude every two seconds, independently of video seeds.
    // shortcut: repeats after 128 seconds; use real licensed music before adoption.
    let terms: Vec<_> = (0..64)
        .map(|i| {
            let frequency = 110 + rng.below(1400);
            let amplitude = 10 + rng.below(20);
            format!("0.{amplitude:02}*sin(2*PI*{frequency}*t)*eq(mod(floor(t/2)\\,64)\\,{i})")
        })
        .collect();
    format!("aevalsrc={}:s=8000:c=mono", terms.join("+"))
}
