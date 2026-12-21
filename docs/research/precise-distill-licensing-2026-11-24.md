# Precise distillation licensing findings (2026-11-24)

## Decision

The published SSCD repository terms do **not** presently show a teacher-license
barrier to distributing a distilled student commercially. The earlier
noncommercial SSCD/ISC terms are still important: the repository began under
CC BY-NC 4.0, then explicitly changed its `LICENSE` to MIT in
`6db4262c5d7896417d6d4d3737a0393ff7726201` ("Relicense to MIT") on 2022-07-18.
The current README publishes `sscd_disc_mixup` pretrained files for reproducing
the results and says the SSCD codebase is MIT. No separate terms are attached to
the model download itself. Preserve Meta's copyright and MIT notice, and obtain
legal review if a model-release needs stronger provenance than this public
grant. Do not describe the current teacher as CC BY-NC.

DISC21 is the actual commercial release concern. The official ISC2021
repository identifies the project/dataset as CC BY-NC 4.0 and defines
noncommercial use as use not primarily intended for commercial advantage or
monetary compensation. CC BY-NC permits noncommercial sharing and adaptation
with attribution, license notice, and change indication, but it is not a
commercial-clear data license. A DISC21-trained model intended for sale or
commercial distribution is therefore not a safe cleared path on the evidence
here. Keep DISC21 pilots noncommercial or obtain a separate permission.

For a commercial candidate, prefer unlabeled video frames with recorded
permissive rights and keep the SSCD teacher, or train a self-supervised teacher
from the same cleared corpus without SSCD. A permissive alternative teacher is
also acceptable, but it must repeat the contract/corpus provenance and quality
evaluation rather than assuming equivalence.

## MobileNetV4/timm

The `pytorch-image-models` repository is Apache-2.0. The selected Hugging Face
cards declare Apache-2.0 for both:

- `timm/mobilenetv4_conv_small.e2400_r224_in1k`
- `timm/mobilenetv4_conv_medium.e500_r256_in1k`

Apache-2.0 can be bundled with an MIT application. Redistribution must retain
the Apache license/copyright/patent/attribution notices and mark modified
files. An exported ONNX derivative containing these weights should carry the
Apache notices; it is not made MIT merely because the surrounding application
is MIT.

## Training candidates

| Asset | Published terms | Shipping implication |
| --- | --- | --- |
| SSCD `sscd_disc_mixup` | Current upstream project is MIT; no separate weight terms found | No current-term noncommercial block; retain Meta notice and MIT grant |
| DISC21/ISC2021 | CC BY-NC 4.0 | Noncommercial research/pilot only absent separate permission; not cleared for a commercial model |
| timm code | Apache-2.0 | Compatible with an MIT app when Apache notices/changes are retained |
| MobileNetV4 selected weight cards | Apache-2.0, ImageNet-1k | Compatible with an MIT app subject to Apache notices and data-provenance review |

This is provenance research, not legal advice. The release must still review
privacy/publicity, source-image rights, attribution, and any terms not granted
by a software/model license.

## Licensed-video source review (2026-11-25)

The split-noref order in `docs/superpowers/plans/2026-11-25-single-pipeline.md`
needs video-specific training diversity. A release corpus must be built from
per-file provenance rows and must remain disjoint from VCSL, FIVR, VCDB, and
synthetic v2. "A license allows commercial reuse" is not by itself a claim that
every training/weight legal question is settled in every jurisdiction:
copyright exceptions, publicity/privacy, and model-rights rules remain
separate. Retain source files' attribution and license records and obtain
counsel review before a commercial weight release.

| Source | License available for this purpose | Per-file metadata and size | Download method | Eval overlap / weight decision |
| --- | --- | --- | --- | --- |
| **Wikimedia Commons video** | File-specific CC0, Public Domain, CC BY, CC BY-SA, and restricted variants. Select only CC0/PD/CC BY initially. Commons says all files should be reusable subject to the file's license and warns that attribution, ShareAlike, trademarks/personality/privacy and license correctness must be checked. | Strong: file description has copyright/license/creator; MediaWiki `imageinfo` exposes `url`, `size`, dimensions, MIME, checksum and `extmetadata`, including parsed metadata fields. Exact bytes are known before download. | `commons.wikimedia.org/w/api.php` with `prop=imageinfo`, `iiprop=url|size|mime|sha1|extmetadata`, then the returned file URL. No bulk mirror is needed. | **Recommended first source**, CC0/PD before CC BY. No inherent VCSL/FIVR/VCDB exclusion, and Commons may contain Blender films or reuploads, so title/URL and decoded-fingerprint screening is mandatory. Trained weights do not redistribute source pixels, but retain attribution and license records for CC BY. |
| **Pexels video** | Pexels' site license says photos/videos are free to use and modify, attribution is not required, but unaltered standalone resale/redistribution and stock-platform reuse are prohibited. | Medium: API returns video ID, page URL, creator, duration, dimensions, FPS and rendition URLs, but not a per-file Creative Commons identifier or byte size. Exact size requires a `HEAD` on the chosen rendition. | Official Videos API with a Pexels API key, selecting the lowest adequate rendition. API guidelines require source/creator links and cap normal requests. | **Conditional, not first choice.** Commercial use/modification is granted, but it is a platform license rather than CC0/CC BY provenance and terms do not expressly state the desired trained-weight redistribution position. Legal review is needed. It must be fingerprint-screened because stock-video mirrors can enter eval collections. |
| **Pixabay video** | Videos returned by the API are released under the Pixabay Content License. The license permits many commercial uses but prohibits standalone distribution/substantially unchanged resale and requires attention to trademarks, people, and model/platform restrictions. | Good: API returns source/creator ID, page URL, four rendition URLs, width/height and approximate byte `size`. The response does not provide a universal CC license identifier. | `https://pixabay.com/api/videos/` with an API key; `download=1` on a rendition URL. Pixabay explicitly disallows systematic mass downloads, so use a bounded human-reviewed list or other authorization. | **Conditional, not a bulk training source as configured.** The platform's commercial license is less portable than explicit CC/PD provenance; obtain weight-release review. Fingerprint screening is still required for eval leakage. |
| **Internet Archive video, verified PD/CC0** | IA hosts heterogeneous rights. It does not give one license to all items. Only rows with item metadata explicitly showing Public Domain, CC0, or accepted CC BY should enter the release manifest; "archive availability" is not permission. IA's stock-footage collection advertises PD/CC and item pages expose `Usage`. | Strong when populated: `metadata/{identifier}` returns item metadata, each file's name/source/format/size/checksums, item size and server/file listing. License fields are uploader-supplied and must be reviewed item by item. | Advanced Search/metadata API to build a bounded candidate list, then a selected original file from `/download/{identifier}/{filename}`. Check file size and expected checksum before transfer. | **Recommended after Commons**, limited to independently verified PD/CC0/CC BY item metadata. Risk of historical news/film mirrors is high; reject any VCSL/FIVR/VCDB/Blender-title or fingerprint match. |
| **Blender Open Movies (CC-BY)** | Blender Studio publishes the open films and production content for reuse, with CC attribution terms on the film/project releases. Record the exact film license and contributor credit from its project/download. | Variable by release. Finished-video downloads are commonly hundreds of MiB to multiple GiB; production archives can reach hundreds of GiB. Obtain the listed file's exact size with `HEAD` or the file index before approval. | Official Blender Studio project gallery or `download.blender.org` file list; do not recursively fetch production archives. | **Exclude from this corpus.** Synthetic v2 already uses Big Buck Bunny, Caminandes, Elephant's Dream/ED 1024, and Tears of Steel, including clips/re-encodes. Every copy and scene extract is an eval leak. Other open movies may still be reviewed as separate later candidates only. |
| **Vimeo Creative Commons** | Vimeo lets uploaders apply CC BY, CC BY-SA/ND, CC BY-NC variants, or CC0. Only CC BY/CC0 passes this release filter; CC BY-SA/ND adds adaptation/distribution questions and NC is ineligible. | Per-video page exposes the applied license and creator. Vimeo can search CC by license, but owner download permission is separate and Vimeo warns it cannot guarantee that the uploader owns all rights. | Search Vimeo's CC page/license filter, inspect the page, then use an owner-enabled download or API download with that item's rights/terms. | **Conditional, lower priority.** Per-file CC exists, but uploader-rights risk and download availability reduce provenance confidence. Screen against all eval sets; require an affirmative rights record for each selected video. |

### Recommendation

Use a small, auditable CC0/PD-first Commons/Internet Archive pilot rather than a
large stock-site scrape. Add CC BY rows only with complete creator/title/license/
landing-URL/attribution records. Defer Pexels and Pixabay until release counsel
confirms that their platform licenses cover training and weight distribution for
the intended release, and until per-item provenance is recorded outside the
API. Treat Vimeo CC as a manual, exceptional source, not an automated corpus.
Do not use Blender Open Movies in this run because the synthetic-v2 source
movies are themselves part of held-out evaluation.

No platform guarantees zero overlap with VCSL, FIVR, or VCDB. A source is
commercially usable only after exact/near-duplicate frame screening, not just a
metadata search. Preserve a machine-readable rejection record for all
eval-like candidates rather than deleting the evidence silently.

### Noref training-frame preparation design

`scripts/distill/prepare_video_data.py` now implements the approved small
pilot. It decodes each approved source on `D:` with the same decoder exclusions that the
future product noref branch will use:

```text
ffmpeg -v error -hide_banner -nostdin
  -skip_frame noref -skip_loop_filter all -threads:v 2 -i <source>
  -map 0:v:0 -an -sn -dn
  -vf "fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=320:320"
  -fps_mode passthrough -start_number 0
  D:\dupesift-distill\video-frames\<source-id>\frame-%09d.png
```

The preparer first generated a download/frame-count/byte plan, failed on
unknown/unsafe licenses and expected evaluation tokens, and stop before I/O if
the plan exceeds the approved `D:` budget. It then emits a 1 fps frame
manifest with source ID, frame second, shot, source checksum, frame checksum,
license/URL, creator/attribution, and release eligibility. Before cache
generation, matched sampled frames against VCSL/FIVR/VCDB/synthetic-v2
fingerprints and rejected near duplicates.

### Approved pilot outcome (2026-11-26)

The audited pilot used Commons only because its bounded approved plan already
covered the target; Internet Archive was not needed. The final manifest contains
75,000 frames from 252 source videos:

| License | Source videos | Accepted frames |
| --- | ---: | ---: |
| CC0-1.0 | 19 | 1,695 |
| PDM-1.0 | 233 | 73,305 |

Before filtering, the selected download plan represented 324 sources and
42,937,250,013 bytes. Across 252 processed downloads, the raw files occupied
36,440,427,783 bytes before reaching the 75,000-frame cap; 40 GiB was never
exceeded. The retained training files are 50,000 Open Images JPGs, 75,000
licensed video PNGs, and 5,000 DISC21 validation JPGs. Raw downloaded videos
and scratch/partial/temp logs were removed after preparation.

Eval screening loaded 69,491 unique Tier2 pHashes from four DBs covering
synthetic v2, VCSL, FIVR, and VCDB. It rejected 82 noref frames at Hamming
distance 4 or lower, plus 367 cross-source pHash duplicates. Source title/URL
screening rejected one Caminandes and one Big Buck Bunny candidate before
download. The run also removed 1,564 black/flat frames and 38,732 adjacent
near-duplicate frames. No exact source hash hit was reported.

The final `pilot-training.jsonl` has 125,000 rows (50,000 Open Images +
75,000 video). `pilot-validation-disc21.jsonl` retains 5,000 DISC21 rows and is
never merged into training. Every video row has source ID/title, source/landing
URL, author, license URL/name, 1 fps timestamp, shot, frame SHA-256, source
SHA-1, and pHash. This is provenance evidence, not legal advice; it does not
replace a commercial-release review of publicity/privacy/model rights.

The H 255 transfer tar is
`D:\dupesift-distill\transfer\dupesift-distill-data-20261126.tar`: 12,984,832,000
bytes, 130,011 files including its transfer README, payload 12,751,850,718
bytes. SHA-256:
`80cc2a041058a8e719df17ca651cf8ad5b0f502ff910017ceec4e6ed70799109`. Tar
member names and byte totals were independently verified against the source.

### Video-source primary references

- Commons reuse and per-file obligations:
  <https://commons.wikimedia.org/wiki/Commons:Reusing_content_outside_Wikimedia>
- MediaWiki `imageinfo` URL/size/MIME/checksum/extmetadata fields:
  <https://www.mediawiki.org/wiki/API:Imageinfo>
- Creative Commons license grants:
  <https://creativecommons.org/cc-licenses/>
- Creative Commons AI/copyright guidance:
  <https://creativecommons.org/cc-license-guidance/>
- Pexels license:
  <https://www.pexels.com/license/>
- Pexels Videos API response fields and rendition URLs:
  <https://www.pexels.com/api/documentation/>
- Pixabay API video license scope, rendition sizes, approximate bytes and
  download URLs:
  <https://pixabay.com/api/docs/>
- Pixabay Content License summary:
  <https://pixabay.com/service/license-summary/>
- Internet Archive metadata format, including per-file size/checksums:
  <https://archive.org/developers/metadata.html>
  and <https://archive.org/developers/md-read.html>
- Internet Archive stock-footage collection/license filter:
  <https://archive.org/details/stock_footage?and%5B%5D=subject%3A%22Public+Domain%22>
- Blender Open Movies project page:
  <https://studio.blender.org/films/>
  and Big Buck Bunny project:
  <https://studio.blender.org/projects/big-buck-bunny/>
- Vimeo Creative Commons license descriptions and commercial/NC distinctions:
  <https://help.vimeo.com/hc/en-us/articles/12427652203153-About-Creative-Commons-licenses>
- Vimeo CC search:
  <https://help.vimeo.com/hc/en-us/articles/12427640357905-Can-I-search-by-Creative-Commons-licenses>
- Vimeo warning about uploader rights:
  <https://help.vimeo.com/hc/en-us/articles/12427604972305-I-want-to-use-a-Creative-Commons-video-I-saw-on-Vimeo-Do-I-need-permission>

## Primary sources

- SSCD current license:
  <https://github.com/facebookresearch/sscd-copy-detection/blob/main/LICENSE>
- SSCD current README and pretrained model publication:
  <https://github.com/facebookresearch/sscd-copy-detection/blob/main/README.md>
- SSCD relicense commit:
  <https://github.com/facebookresearch/sscd-copy-detection/commit/6db4262c5d7896417d6d4d3737a0393ff7726201>
- ISC2021 license statement:
  <https://github.com/facebookresearch/isc2021/blob/main/README.md>
- ISC2021 CC BY-NC 4.0 legal text:
  <https://github.com/facebookresearch/isc2021/blob/main/LICENSE>
- CC BY-NC 4.0 deed:
  <https://creativecommons.org/licenses/by-nc/4.0/>
- timm Apache-2.0:
  <https://github.com/huggingface/pytorch-image-models/blob/main/LICENSE>
- Conv-Small model card:
  <https://huggingface.co/timm/mobilenetv4_conv_small.e2400_r224_in1k>
- Conv-Medium model card:
  <https://huggingface.co/timm/mobilenetv4_conv_medium.e500_r256_in1k>
